/**
 * The effects around and at the edge of an object (`a:effectLst`, ECMA-376 §20.1.8.26),
 * which are made of the object as one picture. The engine reads them and says how to draw
 * the object; the page draws it on canvases of its own and blurs, cuts and tints those.
 *
 * All of them lie on the pixels of the page's canvas, so that an object that is turned,
 * mirrored or enlarged is drawn as sharp as it is without effects, and what clips the page
 * clips the result. A blur is the shadow that a canvas casts, which each browser has.
 */
import { spend, type Allowance } from "./recolor.js";

/** The effects of an object, its lengths in the units of the page. The engine writes it as JSON (`Layered` in engine/effect.rs). */
export interface Effects {
  /** The shadow of the object and its glow, as a canvas has it (`a:outerShdw`, §20.1.8.45). */
  shadow?: { color: string; dx: number; dy: number; blur: number };
  /** A colour around the object, fading out at `radius` (`a:glow`, §20.1.8.32). */
  glow?: { color: string; alpha: number; radius: number };
  /** How far inside its edge the object is whole (`a:softEdge`, §20.1.8.53). */
  softEdge?: number;
}

/** The frame of an object, whose corner is the origin, and how far its ink reaches out of it. */
export interface Extent {
  w: number;
  h: number;
  ink: number;
}

/** The most pixels of a canvas for what is seen in detail: what Safari on a phone can have. */
const DETAIL_PIXELS = 2 ** 24;
/** The most pixels of a canvas for what is blurred. */
const BLURRED_PIXELS = 2 ** 22;
/**
 * What a canvas costs at least, in pixels: with its draws it takes half a millisecond on a
 * laptop, however small it is. So a paint has some 250 objects with a glow or a soft edge,
 * in half a second.
 */
const CANVAS_PIXELS = 2 ** 16;
/** How many pixels a radius has in a blurred canvas: one more would not be seen. */
const RADIUS_PIXELS = 48;
/** How far {@link Layers.spread} reads, in radii. */
const SPREAD_REACH = 1.25;

/** Device pixels: left, top, right, bottom. */
type Rect = [number, number, number, number];

const grown = ([x0, y0, x1, y1]: Rect, by: number): Rect => [x0 - by, y0 - by, x1 + by, y1 + by];
const common = (a: Rect, b: Rect): Rect => [Math.max(a[0], b[0]), Math.max(a[1], b[1]), Math.min(a[2], b[2]), Math.min(a[3], b[3])];
const around = (a: Rect, b: Rect): Rect => [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[2], b[2]), Math.max(a[3], b[3])];

/** A canvas over a part of the page: its corner in device pixels, and `q` of its pixels for each of those. */
interface Layer {
  ctx: CanvasRenderingContext2D;
  x: number;
  y: number;
  q: number;
}

/**
 * The canvases that one object needs. Each is given back once it is drawn, as Safari counts
 * those that are not collected yet.
 */
class Layers {
  readonly #made: HTMLCanvasElement[] = [];

  constructor(
    readonly draw: (ctx: CanvasRenderingContext2D) => void,
    readonly matrix: DOMMatrix,
    readonly allowance: Allowance,
  ) {}

  /** An empty one over `rect`, `q` of its pixels for each of the page or fewer, at most `most`. */
  #layer(rect: Rect, q: number, most: number): Layer {
    const [x, y] = [Math.floor(rect[0]), Math.floor(rect[1])];
    const [w, h] = [Math.ceil(rect[2]) - x, Math.ceil(rect[3]) - y];
    q = Math.min(q, Math.sqrt(most / (w * h)));
    const canvas = document.createElement("canvas");
    this.#made.push(canvas);
    canvas.width = Math.ceil(w * q);
    canvas.height = Math.ceil(h * q);
    spend(this.allowance, Math.max(canvas.width * canvas.height, CANVAS_PIXELS));
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new NoCanvas();
    return { ctx, x, y, q };
  }

  /** The object as it lies on the page, without effects. */
  #object(rect: Rect, q: number, most: number): Layer {
    const layer = this.#layer(rect, q, most);
    const { a, b, c, d, e, f } = this.matrix;
    layer.ctx.save();
    layer.ctx.setTransform(layer.q * a, layer.q * b, layer.q * c, layer.q * d, layer.q * (e - layer.x), layer.q * (f - layer.y));
    this.draw(layer.ctx);
    layer.ctx.restore();
    return layer;
  }

  /** `from` in one colour, blurred by a deviation of `sigma` device pixels. It is given back. */
  #blurred(from: Layer, sigma: number, color: string): Layer {
    const { width, height } = from.ctx.canvas;
    const rect: Rect = [from.x, from.y, from.x + width / from.q, from.y + height / from.q];
    const { ctx } = this.#layer(rect, from.q, BLURRED_PIXELS);
    // Only the shadow falls on the canvas.
    ctx.shadowColor = color;
    ctx.shadowBlur = 2 * sigma * from.q;
    ctx.shadowOffsetX = width;
    ctx.drawImage(from.ctx.canvas, -width, 0);
    free(from.ctx.canvas);
    return { ...from, ctx };
  }

  /** Make all that is there at all as good as opaque. */
  #harden({ ctx }: Layer): void {
    for (let i = 0; i < 5; i++) ctx.drawImage(ctx.canvas, 0, 0);
  }

  /**
   * `from` in one colour and fading out around it: whole at its edge, half at half of
   * `radius`, nothing at `radius`. A guess, for the glow and for the soft edge alike. It is
   * grown by half of the radius first, by a blur that is hardened, then blurred.
   */
  #spread(from: Layer, radius: number, color: string): Layer {
    const wide = this.#blurred(from, radius / 4, "#000");
    this.#harden(wide);
    return this.#blurred(wide, radius / 6, color);
  }

  /** Draw `from` where it lies onto `to`, and give it back. */
  #put(to: Layer, from: Layer, how: GlobalCompositeOperation, alpha = 1): void {
    const { width, height } = from.ctx.canvas;
    const scale = to.q / from.q;
    to.ctx.save();
    to.ctx.globalCompositeOperation = how;
    to.ctx.globalAlpha = alpha;
    to.ctx.drawImage(from.ctx.canvas, (from.x - to.x) * to.q, (from.y - to.y) * to.q, width * scale, height * scale);
    to.ctx.restore();
    free(from.ctx.canvas);
  }

  /** The object with what changes itself: its soft edge, `softEdge` device pixels wide. */
  body(rect: Rect, q: number, most: number, softEdge: number): Layer {
    const body = this.#object(rect, q, most);
    if (softEdge > 0) {
      // What is not the object, spread into it.
      const rest = this.#object(grown(rect, softEdge * SPREAD_REACH), Math.min(q, RADIUS_PIXELS / softEdge), BLURRED_PIXELS);
      this.#harden(rest);
      rest.ctx.globalCompositeOperation = "source-out";
      rest.ctx.fillRect(0, 0, rest.ctx.canvas.width, rest.ctx.canvas.height);
      this.#put(body, this.#spread(rest, softEdge, "#000"), "destination-out");
    }
    return body;
  }

  /** Put a glow of `radius` device pixels behind `body`, which lies in `rect`. */
  glow(body: Layer, rect: Rect, softEdge: number, radius: number, color: string, alpha: number): void {
    const wide = this.body(grown(rect, radius * SPREAD_REACH), Math.min(1, RADIUS_PIXELS / radius), BLURRED_PIXELS, softEdge);
    this.#put(body, this.#spread(wide, radius, color), "destination-over", alpha);
  }

  release(): void {
    this.#made.forEach(free);
  }
}

function free(canvas: HTMLCanvasElement): void {
  canvas.width = canvas.height = 0;
}

/** The browser has no memory left for a canvas. */
class NoCanvas extends Error {}

/**
 * Draw on `ctx` the object that `draw` draws, with its `effects`. It is drawn without
 * them where the size of the canvas is not known, the page has no canvas for that, or this
 * paint has made too many.
 */
export function drawWithEffects(
  ctx: CanvasRenderingContext2D,
  effects: Effects,
  { w, h, ink }: Extent,
  draw: (ctx: CanvasRenderingContext2D) => void,
  allowance: Allowance,
): void {
  const { width, height } = ctx.canvas;
  if (!(width > 0 && height > 0) || !spend(allowance, 0)) return draw(ctx);
  const m = ctx.getTransform();
  const scale = Math.sqrt(Math.abs(m.a * m.d - m.b * m.c));
  const { shadow, glow } = effects;
  const [glowing, softEdge] = [(glow?.radius ?? 0) * scale, (effects.softEdge ?? 0) * scale];
  // Where the object is and glows, and what of that the page shows or has the shadow of.
  const corners = [[-ink, -ink], [w + ink, -ink], [w + ink, h + ink], [-ink, h + ink]] as const;
  const xs = corners.map(([x, y]) => m.a * x + m.c * y + m.e);
  const ys = corners.map(([x, y]) => m.b * x + m.d * y + m.f);
  const object: Rect = grown([Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)], glowing + 1);
  let seen: Rect = [0, 0, width, height];
  if (shadow) {
    const [dx, dy] = [shadow.dx * scale, shadow.dy * scale];
    const from: Rect = [seen[0] - dx, seen[1] - dy, seen[2] - dx, seen[3] - dy];
    seen = around(seen, grown(from, 1.5 * shadow.blur * scale));
  }
  const rect = common(object, seen);
  // Written so that what is not a number fails it too.
  if (!(rect[2] > rect[0] && rect[3] > rect[1])) return;

  const layers = new Layers(draw, m, allowance);
  try {
    const body = layers.body(rect, 1, DETAIL_PIXELS, softEdge);
    if (glow && glowing > 0) layers.glow(body, rect, softEdge, glowing, glow.color, glow.alpha);
    ctx.save();
    if (shadow) {
      ctx.shadowColor = shadow.color;
      ctx.shadowOffsetX = shadow.dx * scale;
      ctx.shadowOffsetY = shadow.dy * scale;
      ctx.shadowBlur = shadow.blur * scale;
    }
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    const { canvas } = body.ctx;
    ctx.drawImage(canvas, body.x, body.y, canvas.width / body.q, canvas.height / body.q);
    ctx.restore();
  } catch (error) {
    if (!(error instanceof NoCanvas)) throw error;
    draw(ctx);
  } finally {
    layers.release();
  }
}
