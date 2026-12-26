/**
 * Display-list REPLAY — the main-thread half of
 * the off-main-thread render hybrid. The worker runs the engine against a
 * RecordingPainter and ships back a flat display list; this module replays that
 * list onto the real (GPU-backed) `<canvas>` 2D context via `ctx.*` calls — so
 * GPU compositing and `document.fonts` stay on the main thread (no font fork).
 *
 * The wire form is `{ opcodes: Float64Array, strings: string[] }` (see the Rust
 * encoder in crates/parasma-wasm/src/engine/displaylist.rs). `replayDisplayList`
 * walks the f64 opcode stream with an index-based switch — no per-command object
 * allocation. The OPCODE NUMBERS + per-opcode arg order below MUST stay identical
 * to the Rust `OP_*` constants; they are the cross-language contract.
 *
 * `display-list-golden.test.ts` holds this file to that contract: it compares
 * every exported `OP_*`/`TILE_*` constant with the table the Rust encoder writes
 * to `display-list-golden.json`, then replays that file's stream. Export each new
 * constant, or the test cannot see it.
 */

import { drawWithEffects, type Effects } from "./effects.js";
import { recolored, type Allowance } from "./recolor.js";

// ── Opcode contract — MUST match engine/displaylist.rs OP_* constants ────────-
export const OP_SAVE = 0;
export const OP_RESTORE = 1;
export const OP_BEGIN_PATH = 2;
export const OP_CLOSE_PATH = 3;
export const OP_MOVE_TO = 4;
export const OP_LINE_TO = 5;
export const OP_RECT = 6;
export const OP_ARC = 7;
export const OP_ARC_ACW = 8;
export const OP_ELLIPSE = 9;
export const OP_QUAD_TO = 10;
export const OP_BEZIER_TO = 11;
export const OP_FILL = 12;
export const OP_STROKE = 13;
export const OP_CLIP = 14;
export const OP_FILL_RECT = 15;
export const OP_STROKE_RECT = 16;
export const OP_FILL_TEXT = 17;
export const OP_STROKE_TEXT = 18;
export const OP_SET_FONT = 19;
export const OP_SET_TEXT_ALIGN = 20;
export const OP_SET_TEXT_BASELINE = 21;
export const OP_SET_FILL_STYLE = 22;
export const OP_SET_STROKE_STYLE = 23;
export const OP_SET_LINE_WIDTH = 24;
export const OP_SET_GLOBAL_ALPHA = 25;
export const OP_SET_SHADOW_COLOR = 26;
export const OP_SET_SHADOW_OFFSET_X = 27;
export const OP_SET_SHADOW_OFFSET_Y = 28;
export const OP_SET_SHADOW_BLUR = 29;
export const OP_TRANSLATE = 30;
export const OP_ROTATE = 31;
export const OP_SCALE = 32;
export const OP_SET_TRANSFORM = 33;
export const OP_DRAW_IMAGE = 34;
// PML style primitives — the FIRST variable-length, count-prefixed opcodes.
export const OP_SET_LINEAR_GRADIENT = 35;
export const OP_SET_RADIAL_GRADIENT = 36;
export const OP_SET_PATTERN_FILL = 37;
export const OP_SET_LINE_DASH = 38;
export const OP_CLEAR_LINE_DASH = 39;
/** `fontKerning`: 1 = "normal", 0 = "none". */
export const OP_SET_FONT_KERNING = 40;
/** `key, sx, sy, sw, sh, dx, dy, dw, dh`: the source in fractions of the bitmap's size. */
export const OP_DRAW_IMAGE_CROP = 41;
/**
 * `x0, y0, x1, y1, width, ends`: a box between two corners, or a line where `width` is
 * above 0, on whole device pixels. The line begins and ends as one of width `ends`
 * across it does.
 */
export const OP_FILL_ON_PIXELS = 42;
export const OP_DASH_ON_PIXELS = 43;
/** `x0, y0, x1, y1, x, y, size`: a box in the pattern that was set last, on whole device pixels. */
export const OP_PATTERN_ON_PIXELS = 44;
/** 1 = from here on, an image that is not there has no placeholder; 0 = it has one. */
export const OP_LEAVE_MISSING_IMAGES = 45;
/** As `OP_DRAW_IMAGE_CROP`, with the text of a `Recolor` (recolor.ts) after the key. */
export const OP_DRAW_IMAGE_RECOLORED = 46;
/**
 * An object with effects: the text of its `Effects` and the numbers of its `Extent`
 * (effects.ts), how many numbers follow, and these: the commands that draw it, its frame's
 * corner at the origin.
 */
export const OP_DRAW_WITH_EFFECTS = 47;
// pattern-tile sub-tags (mirror engine/displaylist.rs TILE_LINE / TILE_DOT).
export const TILE_LINE = 0;
export const TILE_DOT = 1;

/** How many device px a pixel of a picture takes that is drawn `x` by `y` large: the more of both sides. */
function magnified(ctx: CanvasRenderingContext2D, x: number, y: number): number {
  const { a, b, c, d } = ctx.getTransform();
  return Math.max(Math.hypot(a, b) * x, Math.hypot(c, d) * y);
}

/** One rasterisable pattern-tile primitive (mirrors the Rust `TilePrim`). */
type TilePrim =
  | { tag: typeof TILE_LINE; x1: number; y1: number; x2: number; y2: number; lw: number }
  | { tag: typeof TILE_DOT; x: number; y: number; s: number };

/**
 * `value`, a length in the coordinates the display list draws in, in the
 * DEVICE px a canvas shadow is measured in.
 *
 * `shadowOffsetX`, `shadowOffsetY` and `shadowBlur` are the only canvas
 * lengths the current transform does not apply, so a shadow replayed as the
 * list recorded it would draw the same size at every zoom — a sixth of its
 * proper size at 600 %. The list records what the engine drew in, like every
 * other length, and this converts it by the scale the context draws at:
 * `sqrt(|det|)` of its matrix, which a rotation or a flip leaves alone. The
 * MIRROR of the Rust `CanvasPainter::device` (engine/paint.rs), so the
 * in-process canvas and the worker replay put a shadow in the same place.
 *
 * Zero needs no conversion, so clearing a shadow asks the context nothing;
 * a context whose `getTransform` is missing or answers nothing leaves the
 * length as it is.
 */
function deviceLength(ctx: CanvasRenderingContext2D, value: number): number {
  if (value === 0) return value;
  const m = ctx.getTransform?.();
  if (!m) return value;
  const scale = Math.sqrt(Math.abs(m.a * m.d - m.b * m.c));
  return scale > 0 && Number.isFinite(scale) ? value * scale : value;
}

/** A canvas transform, as `getTransform` gives it. */
type Matrix = Pick<DOMMatrix, "a" | "b" | "c" | "d" | "e" | "f">;
const IDENTITY: Matrix = { a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 };

/** `m`, if it neither turns nor mirrors what is drawn. */
const upright = (m: Matrix): Matrix => (m.b === 0 && m.c === 0 && m.a > 0 && m.d > 0 ? m : IDENTITY);
/** The nearest place between two pixels. */
const near = (at: number): number => Math.floor(at + 0.5 + 1e-6);

/**
 * The box from `(x0, y0)` to `(x1, y1)` in whole device pixels on a canvas
 * that draws with `m`: each edge moves to the nearest one between two of them, so
 * that boxes which share an edge meet there without a seam. A `width` above 0
 * makes it a line between two points on one axis, and `ends` says how far it
 * reaches there. The MIRROR of the Rust `on_pixels` (engine/paint.rs), which says
 * how a line lies.
 */
function onPixels(m: Matrix, x0: number, y0: number, x1: number, y1: number, width: number, ends: number): [number, number, number, number] {
  const { a, d, e, f } = upright(m);
  const axis = (from: number, to: number, wide: number, scale: number, shift: number): [number, number] => {
    const thick = wide > 0 ? Math.max(near(wide * scale), 1) : 0;
    const before = near(Math.floor(wide / 2) * scale);
    const start = near(from * scale + shift) - before;
    const end = near(to * scale + shift) - before + thick;
    return [(start - shift) / scale, (end - start) / scale];
  };
  const [x, w] = axis(x0, x1, x0 === x1 ? width : ends, a, e);
  const [y, h] = axis(y0, y1, x0 === x1 ? ends : width, d, f);
  return [x, y, w, h];
}

/**
 * Such a box in the pattern that was set last, with a corner of its tiles, `size` pixels
 * to a side, at `(x, y)`. The MIRROR of the Rust `tile_on_pixels` (engine/paint.rs) and
 * of what the painter there does with it.
 */
function patternOnPixels(ctx: CanvasRenderingContext2D, m: Matrix, x0: number, y0: number, x1: number, y1: number, x: number, y: number, size: number): void {
  const { a, d, e, f } = upright(m);
  const axis = (at: number, scale: number, shift: number): [number, number] => {
    const pixel = Math.max(near(scale), 1);
    const tile = size * pixel;
    return [pixel / scale, ((((near(at * scale + shift) % tile) + tile) % tile) - shift) / scale];
  };
  const [[across, left], [down, top]] = [axis(x, a, e), axis(y, d, f)];
  const [bx, by, bw, bh] = onPixels(m, x0, y0, x1, y1, 0, 0);
  ctx.save();
  ctx.imageSmoothingEnabled = false;
  ctx.transform(across, 0, 0, down, left, top);
  ctx.fillRect((bx - left) / across, (by - top) / down, bw / across, bh / down);
  ctx.restore();
}

/**
 * Such a line in dashes, each of them and each gap of `dash` whole device pixels
 * long and counted from `start` on the axis that the line lies on. The MIRROR of the
 * Rust `dashes_on_pixels` and of what the painter there does with it.
 */
function dashOnPixels(ctx: CanvasRenderingContext2D, m: Matrix, x0: number, y0: number, x1: number, y1: number, width: number, start: number, dash: number[]): void {
  const [x, y, w, h] = onPixels(m, x0, y0, x1, y1, width, 1);
  const down = x0 === x1;
  const { a, d, e, f } = upright(m);
  const [scale, shift, from] = down ? [d, f, y0] : [a, e, x0];
  const parts = dash.map((part) => Math.max(near(part * scale), 1));
  const all = parts.reduce((sum, part) => sum + part, 0);
  const past = near(from * scale + shift) - near(start * scale + shift);
  ctx.save();
  ctx.setLineDash(parts.map((part) => part / scale));
  ctx.lineDashOffset = (past % all) / scale;
  ctx.lineWidth = down ? w : h;
  ctx.beginPath();
  if (down) {
    ctx.moveTo(x + w / 2, y);
    ctx.lineTo(x + w / 2, y + h);
  } else {
    ctx.moveTo(x, y + h / 2);
    ctx.lineTo(x + w, y + h / 2);
  }
  ctx.stroke();
  ctx.restore();
}

/**
 * 50/50 blend of two `#rrggbb` colours — the pattern surface-miss fallback,
 * mirroring the Rust `blend_hex_50_str` (pml/mod.rs) so an off-thread
 * `createPattern` miss degrades to the SAME solid the in-process painter paints.
 * A bad hex returns the foreground (`a`), matching the Rust `_ => a`.
 */
function blendHex50(a: string, b: string): string {
  const parse = (h: string): [number, number, number] | null => {
    const s = h.replace(/^#/, "");
    if (s.length !== 6) return null;
    const r = parseInt(s.slice(0, 2), 16);
    const g = parseInt(s.slice(2, 4), 16);
    const bl = parseInt(s.slice(4, 6), 16);
    if (Number.isNaN(r) || Number.isNaN(g) || Number.isNaN(bl)) return null;
    return [r, g, bl];
  };
  const pa = parse(a);
  const pb = parse(b);
  if (!pa || !pb) return a;
  const hx = (n: number): string => (n & 0xff).toString(16).padStart(2, "0");
  // `>> 1` = floor(sum/2), matching the Rust integer `(r1 + r2) / 2`.
  return `#${hx((pa[0] + pb[0]) >> 1)}${hx((pa[1] + pb[1]) >> 1)}${hx((pa[2] + pb[2]) >> 1)}`;
}

/**
 * Re-rasterise a pattern tile offscreen and wrap it in `createPattern(…,
 * "repeat")` — a DIRECT PORT of the Rust `CanvasPainter::set_pattern_fill`
 * stamping loop (paint.rs): a real `<canvas>` (NOT `OffscreenCanvas`, so the
 * tile matches the in-process offscreen tile exactly), `size×size`, bg flood,
 * then fg strokes/dots with `lineCap = "butt"`. NOT device-scaled (a DPR scale
 * would diverge from the in-process tile). Returns `null` on a surface miss.
 */
function rasterizePatternTile(
  ctx: CanvasRenderingContext2D,
  size: number,
  fg: string,
  bg: string,
  prims: TilePrim[],
): CanvasPattern | null {
  const c = document.createElement("canvas");
  c.width = size;
  c.height = size;
  // In memory, so that no fill has to read it back (see the Rust side).
  const t = c.getContext("2d", { willReadFrequently: true });
  if (!t) return null;
  t.fillStyle = bg;
  t.fillRect(0, 0, size, size);
  t.strokeStyle = fg;
  t.fillStyle = fg;
  t.lineCap = "butt";
  for (const prim of prims) {
    if (prim.tag === TILE_LINE) {
      t.lineWidth = prim.lw;
      t.beginPath();
      t.moveTo(prim.x1, prim.y1);
      t.lineTo(prim.x2, prim.y2);
      t.stroke();
    } else {
      t.fillRect(prim.x, prim.y, prim.s, prim.s);
    }
  }
  return ctx.createPattern(c, "repeat");
}

/** The flat wire form a display-list wasm export returns. */
export interface EncodedDisplayList {
  /** Flat opcode + arg stream (see the OP_* contract). */
  opcodes: Float64Array;
  /** Deduplicated string table; string args are f64 indices into this. */
  strings: string[];
}

/**
 * The `[image]` placeholder for a missing/undecoded image — byte-identical to
 * the Rust `draw_image_placeholder` (engine/images.rs), so a key that resolves on
 * one path and misses on the other still produces the same pixels. The worker's
 * RecordingPainter records the key unconditionally; THIS side decides bitmap vs
 * placeholder (it owns the bitmap cache).
 */
function drawImagePlaceholder(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
): void {
  ctx.fillStyle = "#e6edf3";
  ctx.fillRect(x, y, w, h);
  ctx.strokeStyle = "#7d8590";
  ctx.lineWidth = 1.0;
  ctx.strokeRect(x, y, w, h);
  ctx.fillStyle = "#7d8590";
  ctx.font = "11px -apple-system, sans-serif";
  ctx.textBaseline = "alphabetic";
  ctx.fillText("[image]", x + 8.0, y + 18.0);
}

/**
 * Replay an encoded display list onto a 2D context. Pure plumbing: each opcode
 * maps to the identical `ctx.*` call the Rust `CanvasPainter` would have made.
 * `images` resolves the keys of image draws (relId → ImageBitmap);
 * a miss draws the placeholder. The caller owns the context's pre-transform
 * (the list is in the same coordinate space the engine painted in).
 *
 * `onImageDraw` (EMF raster cache): invoked for every image draw whose key
 * starts with `"emf-pic:"` — the worker-mode paint-request funnel feeding the
 * resolution policy. Fired on HIT **and** MISS (a hit at a higher zoom must
 * still trigger the upgrade check; a miss is the first-paint placeholder
 * beat). `dw`/`dh` are the list's page-logical px, for a cropped draw the
 * whole picture's; the caller multiplies by its known zoom·dpr. Inert for
 * documents without EMF keys (prefix filter).
 *
 * The Rust `CanvasPainter` calls it too, for the commands that need the pixels of a
 * picture or a canvas of their own, each a list of its own. `allowance` is what the lists of
 * one paint may spend on those together. `leavesMissing` is what `OP_LEAVE_MISSING_IMAGES`
 * says until the list says otherwise.
 */
export function replayDisplayList(
  ctx: CanvasRenderingContext2D,
  opcodes: Float64Array,
  strings: string[],
  images: Map<string, ImageBitmap>,
  onImageDraw?: (key: string, dw: number, dh: number) => void,
  allowance: Allowance = {},
  leavesMissing = false,
): void {
  const n = opcodes.length;
  let i = 0;
  // The encoder guarantees well-formed [opcode, ...args] frames, so reads are
  // in-bounds; the `!` satisfies `noUncheckedIndexedAccess` (Float64Array
  // indexing is typed `number | undefined` under it) without per-read branching.
  const next = (): number => opcodes[i++]!;
  const str = (): string => strings[opcodes[i++]!] ?? "";
  // Per-replay pattern cache (fresh each call, matching the per-render
  // `CanvasPainter.pattern_cache` lifetime): one rasterised tile per
  // key, so a second identical key reuses it (no second `createElement`).
  const patternCache = new Map<string, CanvasPattern | null>();
  // The context's transform, asked for once until the list changes it.
  let matrix: Matrix | undefined;
  while (i < n) {
    const op = opcodes[i++];
    switch (op) {
      case OP_SAVE:
        ctx.save();
        break;
      case OP_RESTORE:
        ctx.restore();
        matrix = undefined;
        break;
      case OP_BEGIN_PATH:
        ctx.beginPath();
        break;
      case OP_CLOSE_PATH:
        ctx.closePath();
        break;
      case OP_MOVE_TO:
        ctx.moveTo(next(), next());
        break;
      case OP_LINE_TO:
        ctx.lineTo(next(), next());
        break;
      case OP_RECT:
        ctx.rect(next(), next(), next(), next());
        break;
      case OP_ARC:
        ctx.arc(next(), next(), next(), next(), next());
        break;
      case OP_ARC_ACW:
        ctx.arc(next(), next(), next(), next(), next(), next() !== 0);
        break;
      case OP_ELLIPSE:
        ctx.ellipse(next(), next(), next(), next(), next(), next(), next(), next() !== 0);
        break;
      case OP_QUAD_TO:
        ctx.quadraticCurveTo(next(), next(), next(), next());
        break;
      case OP_BEZIER_TO:
        ctx.bezierCurveTo(next(), next(), next(), next(), next(), next());
        break;
      case OP_FILL:
        ctx.fill();
        break;
      case OP_STROKE:
        ctx.stroke();
        break;
      case OP_CLIP:
        ctx.clip();
        break;
      case OP_FILL_RECT:
        ctx.fillRect(next(), next(), next(), next());
        break;
      case OP_STROKE_RECT:
        ctx.strokeRect(next(), next(), next(), next());
        break;
      case OP_FILL_ON_PIXELS:
        matrix ??= ctx.getTransform?.() ?? IDENTITY;
        ctx.fillRect(...onPixels(matrix, next(), next(), next(), next(), next(), next()));
        break;
      case OP_DASH_ON_PIXELS:
        matrix ??= ctx.getTransform?.() ?? IDENTITY;
        dashOnPixels(ctx, matrix, next(), next(), next(), next(), next(), next(), Array.from({ length: next() }, next));
        break;
      case OP_PATTERN_ON_PIXELS:
        matrix ??= ctx.getTransform?.() ?? IDENTITY;
        patternOnPixels(ctx, matrix, next(), next(), next(), next(), next(), next(), next());
        break;
      case OP_FILL_TEXT: {
        const t = str();
        ctx.fillText(t, next(), next());
        break;
      }
      case OP_STROKE_TEXT: {
        const t = str();
        ctx.strokeText(t, next(), next());
        break;
      }
      case OP_SET_FONT:
        ctx.font = str();
        break;
      case OP_SET_TEXT_ALIGN:
        ctx.textAlign = str() as CanvasTextAlign;
        break;
      case OP_SET_TEXT_BASELINE:
        ctx.textBaseline = str() as CanvasTextBaseline;
        break;
      case OP_SET_FILL_STYLE:
        ctx.fillStyle = str();
        break;
      case OP_SET_STROKE_STYLE:
        ctx.strokeStyle = str();
        break;
      case OP_SET_LINE_WIDTH:
        ctx.lineWidth = next();
        break;
      case OP_SET_GLOBAL_ALPHA:
        ctx.globalAlpha = next();
        break;
      case OP_SET_SHADOW_COLOR:
        ctx.shadowColor = str();
        break;
      case OP_SET_SHADOW_OFFSET_X:
        ctx.shadowOffsetX = deviceLength(ctx, next());
        break;
      case OP_SET_SHADOW_OFFSET_Y:
        ctx.shadowOffsetY = deviceLength(ctx, next());
        break;
      case OP_SET_SHADOW_BLUR:
        ctx.shadowBlur = deviceLength(ctx, next());
        break;
      case OP_TRANSLATE:
        ctx.translate(next(), next());
        matrix = undefined;
        break;
      case OP_ROTATE:
        ctx.rotate(next());
        matrix = undefined;
        break;
      case OP_SCALE:
        ctx.scale(next(), next());
        matrix = undefined;
        break;
      case OP_SET_TRANSFORM:
        ctx.setTransform(next(), next(), next(), next(), next(), next());
        matrix = undefined;
        break;
      case OP_DRAW_IMAGE: {
        const key = str();
        const dx = next();
        const dy = next();
        const dw = next();
        const dh = next();
        // EMF raster-cache funnel: report the drawn footprint on hit AND miss
        // (see the doc comment). "emf-pic:" (hyphen+colon) never matches the
        // internal DIB blit keys "emf:{rel}:{n}" or ordinary rels.
        if (onImageDraw && key.startsWith("emf-pic:")) onImageDraw(key, dw, dh);
        const bm = images.get(key);
        if (bm) ctx.drawImage(bm, dx, dy, dw, dh);
        else if (!leavesMissing) drawImagePlaceholder(ctx, dx, dy, dw, dh);
        break;
      }
      case OP_DRAW_IMAGE_CROP:
      case OP_DRAW_IMAGE_RECOLORED: {
        const key = str();
        const recolor = op === OP_DRAW_IMAGE_RECOLORED ? str() : undefined;
        const sx = next();
        const sy = next();
        const sw = next();
        const sh = next();
        const dx = next();
        const dy = next();
        const dw = next();
        const dh = next();
        // An EMF raster is asked for at the size the WHOLE picture draws at,
        // as the in-process paint asks, so the kept part stays sharp. The
        // engine never records an empty source, so `sw`, `sh` are above 0.
        if (onImageDraw && key.startsWith("emf-pic:")) onImageDraw(key, dw / sw, dh / sh);
        const own = images.get(key);
        const bm = own && recolor ? recolored(own, recolor, magnified(ctx, dw / (sw * own.width), dh / (sh * own.height)), allowance) : own;
        if (bm) ctx.drawImage(bm, sx * bm.width, sy * bm.height, sw * bm.width, sh * bm.height, dx, dy, dw, dh);
        else if (!leavesMissing) drawImagePlaceholder(ctx, dx, dy, dw, dh);
        break;
      }
      case OP_SET_LINEAR_GRADIENT: {
        const x0 = next();
        const y0 = next();
        const x1 = next();
        const y1 = next();
        const cnt = next(); // read count BEFORE the stop payload
        const g = ctx.createLinearGradient(x0, y0, x1, y1);
        for (let k = 0; k < cnt; k++) g.addColorStop(next(), str());
        ctx.fillStyle = g;
        break;
      }
      case OP_SET_RADIAL_GRADIENT: {
        const x0 = next();
        const y0 = next();
        const r0 = next();
        const x1 = next();
        const y1 = next();
        const r1 = next();
        const cnt = next();
        const g = ctx.createRadialGradient(x0, y0, r0, x1, y1, r1);
        for (let k = 0; k < cnt; k++) g.addColorStop(next(), str());
        ctx.fillStyle = g;
        break;
      }
      case OP_SET_PATTERN_FILL: {
        const key = str();
        const fg = str();
        const bg = str();
        const size = next();
        const pc = next();
        const prims: TilePrim[] = [];
        for (let k = 0; k < pc; k++) {
          const tag = next();
          if (tag === TILE_LINE) {
            prims.push({ tag: TILE_LINE, x1: next(), y1: next(), x2: next(), y2: next(), lw: next() });
          } else {
            prims.push({ tag: TILE_DOT, x: next(), y: next(), s: next() });
          }
        }
        let pat = patternCache.get(key);
        if (pat === undefined) {
          pat = rasterizePatternTile(ctx, size, fg, bg, prims);
          patternCache.set(key, pat);
        }
        // `pat ?? blend` — an off-thread surface miss degrades to the SAME blend
        // the in-process painter paints (byte-identical fallback parity).
        ctx.fillStyle = pat ?? blendHex50(fg, bg);
        break;
      }
      case OP_SET_LINE_DASH: {
        const cnt = next();
        const segs: number[] = [];
        for (let k = 0; k < cnt; k++) segs.push(next());
        ctx.setLineDash(segs);
        break;
      }
      case OP_CLEAR_LINE_DASH:
        ctx.setLineDash([]);
        break;
      case OP_SET_FONT_KERNING:
        // Ignored where the property is unsupported (it is then never kerned
        // or always kerned by the browser's own default).
        ctx.fontKerning = next() !== 0 ? "normal" : "none";
        break;
      case OP_LEAVE_MISSING_IMAGES:
        leavesMissing = next() !== 0;
        break;
      case OP_DRAW_WITH_EFFECTS: {
        const effects = JSON.parse(str()) as Effects;
        const extent = { w: next(), h: next(), pen: next(), ink: next() };
        const count = next();
        const object = opcodes.subarray(i, (i += count));
        const missing = leavesMissing;
        const draw = (on: CanvasRenderingContext2D): void =>
          replayDisplayList(on, object, strings, images, onImageDraw, allowance, missing);
        drawWithEffects(ctx, effects, extent, draw, allowance);
        break;
      }
      default:
        throw new Error(`replayDisplayList: unknown opcode ${op} at ${i - 1}`);
    }
  }
}
