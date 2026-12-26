/**
 * The display-list wire contract, checked from the TS side.
 *
 * In worker mode the Rust `RecordingPainter` records draw commands,
 * `encode_display_list` packs them into a flat f64 stream plus a string table,
 * and `replayDisplayList` decodes them here. The opcode numbers and argument
 * order in replay.ts are a hand-kept copy of the Rust ones, and a wrong argument
 * count desyncs the stream without an error.
 *
 * `display-list-golden.json` is written by the Rust test
 * `wire_golden_matches_the_fixture` (engine/displaylist.rs). It holds every
 * draw-command variant, encoded by the real encoder, and each command's
 * arguments in wire order. This file replays that stream into a context that
 * logs every call, and checks the log against the decoded list one command at a
 * time. The calls each opcode must produce are stated below, independently of
 * replay.ts.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as replay from "./replay";
import { replayDisplayList } from "./replay";
import goldenJson from "./display-list-golden.json";

type Arg = number | string | boolean;
interface Golden {
  opcodes: Record<string, number>;
  tileTags: Record<"TILE_LINE" | "TILE_DOT", number>;
  strings: string[];
  stream: number[];
  decoded: { op: string; args: Arg[] }[];
  onPixels: { matrix: number[]; args: number[]; rect: number[] }[];
  dashes: { matrix: number[]; args: number[]; dash: number[]; offset: number }[];
  patterns: { matrix: number[]; args: number[]; tile: number[] }[];
}
const golden = goldenJson as Golden;

/** One logged call: a method name and its arguments, or `set <prop>` and the value. */
type Call = { op: string; args: unknown[] };

/** A context stand-in that logs every method call and property write it sees. */
function loggingTarget(prefix: string, log: Call[], returns: Record<string, (...args: unknown[]) => unknown> = {}) {
  return new Proxy(
    {},
    {
      get: (_target, prop) =>
        typeof prop !== "string"
          ? undefined
          : (...args: unknown[]) => {
              log.push({ op: `${prefix}${prop}`, args });
              return returns[prop]?.(...args);
            },
      set: (_target, prop, value) => {
        log.push({ op: `${prefix}set ${String(prop)}`, args: [value] });
        return true;
      },
    },
  );
}

const PATTERN = { pattern: "tile" };
/** Unequal sides, so a cropped draw's source pixels show which side each fraction scaled. */
const BITMAP = { bitmap: "rId7", width: 640, height: 480 } as unknown as ImageBitmap;
/** The replay's bitmap cache: `rId7` hits, every other key misses. */
const IMAGES = new Map([["rId7", BITMAP]]);

let log: Call[];

function makeCtx(): CanvasRenderingContext2D {
  const gradient = (kind: string) => ({
    kind,
    addColorStop: (pos: number, color: string) => log.push({ op: "addColorStop", args: [pos, color] }),
  });
  return loggingTarget("", log, {
    createLinearGradient: () => gradient("linear"),
    createRadialGradient: () => gradient("radial"),
    createPattern: () => PATTERN,
    // A shadow's offset and blur are the only canvas lengths the transform
    // does not apply, so the replay converts them by its scale itself. The
    // identity leaves them as the list recorded them;
    // `shadow-device-scale.test.ts` holds the conversion. A fill on whole
    // device pixels asks for it too, and at the identity they are the units of
    // the list.
    getTransform: () => ({ a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 }),
  }) as CanvasRenderingContext2D;
}

beforeEach(() => {
  log = [];
  // The pattern opcode stamps its tile onto an offscreen <canvas>; log that too.
  const tile = loggingTarget("tile.", log);
  const canvas = loggingTarget("canvas.", log, { getContext: () => tile });
  vi.stubGlobal("document", {
    createElement: (tag: string) => {
      log.push({ op: "document.createElement", args: [tag] });
      return canvas;
    },
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
});

// ── The calls each opcode must produce, from its wire arguments ──────────────

const num = (a: Arg | undefined): number => {
  if (typeof a !== "number") throw new Error(`expected a number argument, got ${String(a)}`);
  return a;
};
const str = (a: Arg | undefined): string => {
  if (typeof a !== "string") throw new Error(`expected a string argument, got ${String(a)}`);
  return a;
};
const bool = (a: Arg | undefined): boolean => {
  if (typeof a !== "boolean") throw new Error(`expected a flag argument, got ${String(a)}`);
  return a;
};
const call = (op: string, ...args: unknown[]): Call => ({ op, args });
/** A command that becomes one call with its arguments passed through unchanged. */
const direct =
  (op: string) =>
  (args: Arg[]): Call[] => [call(op, ...args)];
/** A command that becomes one property write. */
const setter =
  (prop: string) =>
  (args: Arg[]): Call[] => [call(`set ${prop}`, args[0])];
/**
 * A shadow length: it asks the transform for the scale to convert into device
 * px (nothing to convert at zero, so it does not ask), then writes it.
 */
const shadowLength =
  (prop: string) =>
  (args: Arg[]): Call[] =>
    num(args[0]) === 0 ? [call(`set ${prop}`, 0)] : [call("getTransform"), call(`set ${prop}`, args[0])];

/** The `[image]` placeholder a cache miss draws: the same calls as the Rust `draw_image_placeholder`. */
const placeholder = (x: number, y: number, w: number, h: number): Call[] => [
  call("set fillStyle", "#e6edf3"),
  call("fillRect", x, y, w, h),
  call("set strokeStyle", "#7d8590"),
  call("set lineWidth", 1),
  call("strokeRect", x, y, w, h),
  call("set fillStyle", "#7d8590"),
  call("set font", "11px -apple-system, sans-serif"),
  call("set textBaseline", "alphabetic"),
  call("fillText", "[image]", x + 8, y + 18),
];

/** `count, (pos, colour) × count` → one `addColorStop` per stop. */
const colorStops = (rest: Arg[]): Call[] => {
  const count = num(rest[0]);
  expect(rest).toHaveLength(1 + 2 * count);
  return Array.from({ length: count }, (_, k) => call("addColorStop", num(rest[1 + 2 * k]), str(rest[2 + 2 * k])));
};

/** Pattern keys already rasterised in this replay; a repeat reuses the tile. */
let seenPatterns: Set<string>;
/** Whether the replay knows the transform by now; no command after the first fill on pixels changes it. */
let seenTransform: boolean;

const EXPECT: Record<string, (args: Arg[]) => Call[]> = {
  OP_SAVE: direct("save"),
  OP_RESTORE: direct("restore"),
  OP_BEGIN_PATH: direct("beginPath"),
  OP_CLOSE_PATH: direct("closePath"),
  OP_MOVE_TO: direct("moveTo"),
  OP_LINE_TO: direct("lineTo"),
  OP_RECT: direct("rect"),
  OP_ARC: direct("arc"),
  OP_ARC_ACW: direct("arc"),
  OP_ELLIPSE: direct("ellipse"),
  OP_QUAD_TO: direct("quadraticCurveTo"),
  OP_BEZIER_TO: direct("bezierCurveTo"),
  OP_FILL: direct("fill"),
  OP_STROKE: direct("stroke"),
  OP_CLIP: direct("clip"),
  OP_FILL_RECT: direct("fillRect"),
  OP_STROKE_RECT: direct("strokeRect"),
  OP_FILL_TEXT: direct("fillText"),
  OP_STROKE_TEXT: direct("strokeText"),
  OP_SET_FONT: setter("font"),
  OP_SET_TEXT_ALIGN: setter("textAlign"),
  OP_SET_TEXT_BASELINE: setter("textBaseline"),
  OP_SET_FILL_STYLE: setter("fillStyle"),
  OP_SET_STROKE_STYLE: setter("strokeStyle"),
  OP_SET_LINE_WIDTH: setter("lineWidth"),
  OP_SET_GLOBAL_ALPHA: setter("globalAlpha"),
  OP_SET_SHADOW_COLOR: setter("shadowColor"),
  OP_SET_SHADOW_OFFSET_X: shadowLength("shadowOffsetX"),
  OP_SET_SHADOW_OFFSET_Y: shadowLength("shadowOffsetY"),
  OP_SET_SHADOW_BLUR: shadowLength("shadowBlur"),
  OP_TRANSLATE: direct("translate"),
  OP_ROTATE: direct("rotate"),
  OP_SCALE: direct("scale"),
  OP_SET_TRANSFORM: direct("setTransform"),
  OP_DRAW_IMAGE: ([key, dx, dy, dw, dh]) => {
    const k = str(key);
    const [x, y, w, h] = [num(dx), num(dy), num(dw), num(dh)];
    // The EMF raster cache hears about every `emf-pic:` draw, hit or miss, first.
    const notify = k.startsWith("emf-pic:") ? [call("onImageDraw", k, w, h)] : [];
    const bitmap = IMAGES.get(k);
    return [...notify, ...(bitmap ? [call("drawImage", bitmap, x, y, w, h)] : placeholder(x, y, w, h))];
  },
  OP_DRAW_IMAGE_CROP: ([key, sx, sy, sw, sh, dx, dy, dw, dh]) => {
    const k = str(key);
    const [u, v, uw, vh] = [num(sx), num(sy), num(sw), num(sh)];
    const [x, y, w, h] = [num(dx), num(dy), num(dw), num(dh)];
    // The EMF raster cache is told the size the WHOLE picture draws at, so the kept part stays sharp.
    const notify = k.startsWith("emf-pic:") ? [call("onImageDraw", k, w / uw, h / vh)] : [];
    const bitmap = IMAGES.get(k);
    // The source fractions scale by the bitmap's own size into drawImage's 9-argument form.
    const drawn = bitmap
      ? [call("drawImage", bitmap, u * bitmap.width, v * bitmap.height, uw * bitmap.width, vh * bitmap.height, x, y, w, h)]
      : placeholder(x, y, w, h);
    return [...notify, ...drawn];
  },
  // The golden's picture is not there; `recolor.test.ts` holds what one that is there draws.
  OP_DRAW_IMAGE_RECOLORED: ([key, , ...rest]) => EXPECT.OP_DRAW_IMAGE_CROP!([key!, ...rest]),
  // The canvas of this test has no size, so the object is drawn as it is.
  OP_DRAW_WITH_EFFECTS: ([, , , , , count, ...object]) => {
    expect(num(count)).toBeGreaterThan(0);
    const [fillStyle, color, fillRect, ...rect] = object;
    expect([fillStyle, fillRect]).toEqual([golden.opcodes.OP_SET_FILL_STYLE, golden.opcodes.OP_FILL_RECT]);
    const drawn = [...EXPECT.OP_SET_FILL_STYLE!([color!]), ...EXPECT.OP_FILL_RECT!(rect)];
    return [call("getTransform"), call("save"), ...drawn, call("restore")];
  },
  OP_SET_LINEAR_GRADIENT: (args) => [
    call("createLinearGradient", ...args.slice(0, 4).map(num)),
    ...colorStops(args.slice(4)),
    call("set fillStyle", expect.objectContaining({ kind: "linear" })),
  ],
  OP_SET_RADIAL_GRADIENT: (args) => [
    call("createRadialGradient", ...args.slice(0, 6).map(num)),
    ...colorStops(args.slice(6)),
    call("set fillStyle", expect.objectContaining({ kind: "radial" })),
  ],
  OP_SET_PATTERN_FILL: ([key, fg, bg, size, count, ...prims]) => {
    const [k, f, b, s] = [str(key), str(fg), str(bg), num(size)];
    if (seenPatterns.has(k)) return [call("set fillStyle", PATTERN)];
    seenPatterns.add(k);
    // Re-rasterise the tile as the Rust `CanvasPainter::set_pattern_fill` does:
    // flood the background, then stamp each primitive in the foreground.
    const stamps: Call[] = [];
    let at = 0;
    for (let p = 0; p < num(count); p++) {
      const tag = num(prims[at++]);
      const next = () => num(prims[at++]);
      if (tag === golden.tileTags.TILE_LINE) {
        const [x1, y1, x2, y2, lw] = [next(), next(), next(), next(), next()];
        stamps.push(
          call("tile.set lineWidth", lw),
          call("tile.beginPath"),
          call("tile.moveTo", x1, y1),
          call("tile.lineTo", x2, y2),
          call("tile.stroke"),
        );
      } else {
        expect(tag).toBe(golden.tileTags.TILE_DOT);
        const [x, y, side] = [next(), next(), next()];
        stamps.push(call("tile.fillRect", x, y, side, side));
      }
    }
    expect(at).toBe(prims.length);
    return [
      call("document.createElement", "canvas"),
      call("canvas.set width", s),
      call("canvas.set height", s),
      call("canvas.getContext", "2d", { willReadFrequently: true }),
      call("tile.set fillStyle", b),
      call("tile.fillRect", 0, 0, s, s),
      call("tile.set strokeStyle", f),
      call("tile.set fillStyle", f),
      call("tile.set lineCap", "butt"),
      ...stamps,
      call("createPattern", expect.anything(), "repeat"),
      call("set fillStyle", PATTERN),
    ];
  },
  OP_SET_LINE_DASH: ([count, ...segs]) => {
    expect(segs).toHaveLength(num(count));
    return [call("setLineDash", segs.map(num))];
  },
  OP_CLEAR_LINE_DASH: () => [call("setLineDash", [])],
  OP_FILL_ON_PIXELS: (args) => {
    // On whole numbers already: a box as it is, and a line of width 2 with one
    // pixel on each side of its place, to the far side of a thin line at its end.
    const [x0, y0, x1, y1, width, ends] = args.map(num) as [number, number, number, number, number, number];
    const span = (from: number, to: number): [number, number] =>
      from === to ? [from - width / 2, width] : [from, to - from + ends];
    const [[x, w], [y, h]] = [span(x0, x1), span(y0, y1)];
    const asks = seenTransform ? [] : [call("getTransform")];
    seenTransform = true;
    return [...asks, call("fillRect", x, y, w, h)];
  },
  OP_DASH_ON_PIXELS: (args) => {
    // On whole numbers the dashes are as long as the list has them.
    const [x0, y0, x1, y1, width, start, count, ...dash] = args.map(num) as [number, number, number, number, number, number, number];
    expect(dash).toHaveLength(count);
    const down = x0 === x1;
    const all = (dash as number[]).reduce((sum, part) => sum + part, 0);
    const middle = (down ? x0 : y0) - Math.floor(width / 2) + width / 2;
    const [from, to] = down ? [y0, y1 + 1] : [x0, x1 + 1];
    const point = (along: number): [number, number] => (down ? [middle, along] : [along, middle]);
    return [
      call("save"),
      call("setLineDash", dash),
      call("set lineDashOffset", (from - start) % all),
      call("set lineWidth", width),
      call("beginPath"),
      call("moveTo", ...point(from)),
      call("lineTo", ...point(to)),
      call("stroke"),
      call("restore"),
    ];
  },
  OP_PATTERN_ON_PIXELS: (args) => {
    // On whole numbers a unit stays one, counted from a corner of a tile.
    const [x0, y0, x1, y1, x, y, size] = args.map(num) as [number, number, number, number, number, number, number];
    const corner = (at: number): number => at - Math.floor(at / size) * size;
    return [
      call("save"),
      call("set imageSmoothingEnabled", false),
      call("transform", 1, 0, 0, 1, corner(x), corner(y)),
      call("fillRect", x0 - corner(x), y0 - corner(y), x1 - x0, y1 - y0),
      call("restore"),
    ];
  },
  OP_SET_FONT_KERNING: ([on]) => [call("set fontKerning", bool(on) ? "normal" : "none")],
  // It draws nothing itself; what it does to a missing image is told below.
  OP_LEAVE_MISSING_IMAGES: () => [],
};

const runReplay = (stream: number[]): void =>
  replayDisplayList(makeCtx(), new Float64Array(stream), golden.strings, IMAGES, (key, dw, dh) =>
    log.push(call("onImageDraw", key, dw, dh)),
  );

/** Exported constants of replay.ts whose names start with `prefix`. */
const exported = (prefix: string): Record<string, unknown> =>
  Object.fromEntries(Object.entries(replay).filter(([name]) => name.startsWith(prefix)));

describe("display-list wire golden", () => {
  it("replay.ts opcode and tile-tag constants equal the Rust encoder's, with none missing on either side", () => {
    expect(exported("OP_")).toEqual(golden.opcodes);
    expect(exported("TILE_")).toEqual(golden.tileTags);
  });

  it("this test states the calls for every opcode in the golden", () => {
    expect(Object.keys(EXPECT).sort()).toEqual(Object.keys(golden.opcodes).sort());
  });

  it("replays the golden stream into exactly the calls its decoded list implies, command by command", () => {
    seenPatterns = new Set();
    seenTransform = false;
    const expected: Call[] = [];
    const owner: number[] = [];
    golden.decoded.forEach((cmd, n) => {
      const expectFor = EXPECT[cmd.op];
      if (!expectFor) throw new Error(`no expected calls stated for ${cmd.op}`);
      for (const c of expectFor(cmd.args)) {
        expected.push(c);
        owner.push(n);
      }
    });

    runReplay(golden.stream);

    for (let i = 0; i < Math.max(log.length, expected.length); i++) {
      const n = owner[Math.min(i, owner.length - 1)]!;
      expect(log[i], `call ${i}, replaying command #${n} ${JSON.stringify(golden.decoded[n])}`).toEqual(expected[i]);
    }
  });

  it("fills the same device pixels as the Rust painter on a scaled canvas", () => {
    for (const { matrix, args, rect } of golden.onPixels) {
      const [a, b, c, d, e, f] = matrix;
      const filled: number[][] = [];
      const ctx = {
        getTransform: () => ({ a, b, c, d, e, f }),
        fillRect: (...r: number[]) => filled.push(r),
      } as unknown as CanvasRenderingContext2D;
      replayDisplayList(ctx, Float64Array.from([replay.OP_FILL_ON_PIXELS, ...args]), [], IMAGES);
      expect(filled, `${JSON.stringify(args)} under ${JSON.stringify(matrix)}`).toEqual([rect]);
    }
  });

  it("cuts a line into the same dashes as the Rust painter on a scaled canvas", () => {
    for (const { matrix, args, dash, offset } of golden.dashes) {
      const [a, b, c, d, e, f] = matrix;
      log = [];
      const ctx = loggingTarget("", log, { getTransform: () => ({ a, b, c, d, e, f }) }) as CanvasRenderingContext2D;
      replayDisplayList(ctx, Float64Array.from([replay.OP_DASH_ON_PIXELS, ...args]), [], IMAGES);
      const of = (op: string) => log.find((c) => c.op === op)?.args[0];
      expect([of("setLineDash"), of("set lineDashOffset")], `${JSON.stringify(args)} under ${JSON.stringify(matrix)}`).toEqual([dash, offset]);
    }
  });

  it("lays a pattern on the same device pixels as the Rust painter on a scaled canvas", () => {
    for (const { matrix, args, tile } of golden.patterns) {
      const [a, b, c, d, e, f] = matrix;
      log = [];
      const ctx = loggingTarget("", log, { getTransform: () => ({ a, b, c, d, e, f }) }) as CanvasRenderingContext2D;
      replayDisplayList(ctx, Float64Array.from([replay.OP_PATTERN_ON_PIXELS, ...args]), [], IMAGES);
      const [across, down, left, top] = tile;
      const laid = log.find((c) => c.op === "transform")?.args;
      expect(laid, `${JSON.stringify(args)} under ${JSON.stringify(matrix)}`).toEqual([across, 0, 0, down, left, top]);
    }
  });

  it("draws no placeholder for a missing image where the list says so, and draws one that is there", () => {
    const missing = [replay.OP_DRAW_IMAGE, 0, 1, 2, 3, 4];
    const cropped = [replay.OP_DRAW_IMAGE_CROP, 0, 0, 0, 1, 1, 1, 2, 3, 4];
    const there = [replay.OP_DRAW_IMAGE, 1, 5, 6, 7, 8];
    const [key, bitmap] = [...IMAGES][0]!;
    log = [];
    const leave = (on: number): number[] => [replay.OP_LEAVE_MISSING_IMAGES, on];
    const stream = [...leave(1), ...missing, ...cropped, ...there, ...leave(0), ...missing];
    replayDisplayList(makeCtx(), Float64Array.from(stream), ["not there", key], IMAGES);
    expect(log).toEqual([call("drawImage", bitmap, 5, 6, 7, 8), ...placeholder(1, 2, 3, 4)]);
  });

  it("ends on a frame boundary exactly at the end of the stream", () => {
    // An opcode the contract lacks, placed right after the last frame. A decoder
    // that read one argument too many swallows it and returns quietly; one that
    // read too few throws earlier. Only an exact decoder reaches it as an opcode.
    const end = golden.stream.length;
    expect(() => runReplay([...golden.stream, -1])).toThrow(`unknown opcode -1 at ${end}`);
  });
});
