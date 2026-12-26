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
  /** What the object and its glow cast behind them (`a:outerShdw`, §20.1.8.45). */
  shadow?: Shadow;
  /** What all that is not the object casts onto it (`a:innerShdw`, §20.1.8.40). */
  innerShadow?: Shadow;
  /** A colour around the object, fading out at `radius` (`a:glow`, §20.1.8.32). */
  glow?: { color: string; alpha: number; radius: number };
  /** How far inside its edge the object is whole (`a:softEdge`, §20.1.8.53). */
  softEdge?: number;
  reflection?: Reflection;
}

/** A shadow as a canvas has it. */
export interface Shadow {
  color: string;
  dx: number;
  dy: number;
  blur: number;
}

/** The object and its glow once more, scaled and fading out, as on a floor that shines (`a:reflection`, §20.1.8.50). */
export interface Reflection {
  /** How far the axes of the rest are turned against those of the page, clockwise in radians. */
  turn: number;
  /** What it is scaled by along them, where a negative number mirrors it, about which point of the object's box, from -1 for its left and its top to 1, and how far it is moved then. */
  scale: Point;
  about: Point;
  by: Point;
  /** The deviation of its blur. */
  blur: number;
  /** The direction in which it fades, and its opacity at two places along that in its box, 0 to 1. */
  fade: { turn: number; stops: [at: number, alpha: number][] };
}

/** The frame of an object, whose corner is the origin, and how far its outline and all of its ink reach out of it. */
export interface Extent {
  w: number;
  h: number;
  pen: number;
  ink: number;
}

/** The most pixels of a canvas for what is seen in detail: what Safari on a phone can have. */
const DETAIL_PIXELS = 2 ** 24;
/** The most pixels along a side of any: the largest that a graphics card surely takes. */
const SIDE_PIXELS = 2 ** 14;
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
/** The same for the deviation of a reflection's blur. */
const BLUR_PIXELS = 2;
/** How far a blur reads, in deviations: one that reads further is not told from it. */
const BLUR_REACH = 2.5;
/** How far {@link Layers.spread} reads, in radii. */
const SPREAD_REACH = 1.25;

type Point = [x: number, y: number];
/** Device pixels: left, top, right, bottom. */
type Rect = [number, number, number, number];

/** The box of the corners of a rectangle once each is where `to` puts it. */
const boxOf = ([x0, y0, x1, y1]: Rect, to: (x: number, y: number) => Point): Rect => {
  const all = [to(x0, y0), to(x1, y0), to(x1, y1), to(x0, y1)];
  const [xs, ys] = [all.map(([x]) => x), all.map(([, y]) => y)];
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
};
/** Whether there is anything in it. Written so that what is not a number fails it too. */
const isRect = ([x0, y0, x1, y1]: Rect): boolean => x1 > x0 && y1 > y0;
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
    q = Math.min(q, Math.sqrt(most / (w * h)), SIDE_PIXELS / Math.max(w, h));
    return { ctx: this.#canvas(Math.ceil(w * q), Math.ceil(h * q)), x, y, q };
  }

  /** An empty one that lies as `layer` does. */
  #like(layer: Layer): Layer {
    const { width, height } = layer.ctx.canvas;
    return { ...layer, ctx: this.#canvas(width, height) };
  }

  #canvas(width: number, height: number): CanvasRenderingContext2D {
    const canvas = document.createElement("canvas");
    this.#made.push(canvas);
    canvas.width = width;
    canvas.height = height;
    spend(this.allowance, Math.max(width * height, CANVAS_PIXELS));
    const ctx = canvas.getContext("2d");
    if (!ctx) throw new NoCanvas();
    return ctx;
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
    const { width } = from.ctx.canvas;
    const to = this.#like(from);
    const { ctx } = to;
    // Only the shadow falls on the canvas.
    ctx.shadowColor = color;
    ctx.shadowBlur = 2 * sigma * from.q;
    ctx.shadowOffsetX = width;
    ctx.drawImage(from.ctx.canvas, -width, 0);
    free(from.ctx.canvas);
    return to;
  }

  /**
   * `from` in its own colours, which a shadow has not, blurred by a deviation of `sigma` of
   * its own pixels: the sum of copies that are moved, along the one axis and then along the
   * other. It is given back.
   */
  #softened(from: Layer, sigma: number): Layer {
    const reach = Math.ceil(BLUR_REACH * sigma);
    const weights = Array.from({ length: 2 * reach + 1 }, (_, i) => Math.exp(-((i - reach) ** 2) / (2 * sigma ** 2)));
    const sum = weights.reduce((a, b) => a + b);
    for (const [right, down] of [[1, 0], [0, 1]] as const) {
      const to = this.#like(from);
      to.ctx.globalCompositeOperation = "lighter";
      weights.forEach((weight, i) => {
        to.ctx.globalAlpha = weight / sum;
        to.ctx.drawImage(from.ctx.canvas, (i - reach) * right, (i - reach) * down);
      });
      to.ctx.globalAlpha = 1;
      free(from.ctx.canvas);
      from = to;
    }
    return from;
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

  /** What is not the object, black. */
  #rest(rect: Rect, q: number): Layer {
    const rest = this.#object(rect, q, BLURRED_PIXELS);
    this.#harden(rest);
    rest.ctx.globalCompositeOperation = "source-out";
    rest.ctx.fillRect(0, 0, rest.ctx.canvas.width, rest.ctx.canvas.height);
    return rest;
  }

  /** The object with what changes itself: its inner shadow and its soft edge, `softEdge` device pixels wide. */
  body(rect: Rect, q: number, most: number, softEdge: number, shadow?: Shadow): Layer {
    const body = this.#object(rect, q, most);
    if (shadow) {
      const { color, dx, dy, blur } = shadow;
      const sigma = blur / 2;
      const [x0, y0, x1, y1] = grown(rect, BLUR_REACH * sigma + 1);
      const rest = this.#rest([x0 - dx, y0 - dy, x1 - dx, y1 - dy], Math.min(q, RADIUS_PIXELS / (3 * sigma)));
      const fallen = this.#blurred(rest, sigma, color);
      this.#put(body, { ...fallen, x: fallen.x + dx, y: fallen.y + dy }, "source-atop");
    }
    if (softEdge > 0) {
      const rest = this.#rest(grown(rect, softEdge * SPREAD_REACH), Math.min(q, RADIUS_PIXELS / softEdge));
      // It is spread into the object.
      this.#put(body, this.#spread(rest, softEdge, "#000"), "destination-out");
    }
    return body;
  }

  /** Put a glow of `radius` device pixels behind `body`, which lies in `rect`. */
  glow(body: Layer, rect: Rect, softEdge: number, radius: number, color: string, alpha: number): void {
    const wide = this.body(grown(rect, radius * SPREAD_REACH), Math.min(1, RADIUS_PIXELS / radius), BLURRED_PIXELS, softEdge);
    this.#put(body, this.#spread(wide, radius, color), "destination-over", alpha);
  }

  /** What of the reflection of `body` is in `rect`. */
  reflection(body: Layer, rect: Rect, { to, blur, fade }: Mirror): Layer {
    let layer = this.#layer(rect, Math.min(1, BLUR_PIXELS / blur), DETAIL_PIXELS);
    const { q, x, y } = layer;
    const [[e, f], [ax, ay], [cx, cy]] = [to(0, 0), to(1, 0), to(0, 1)];
    layer.ctx.setTransform(q, 0, 0, q, -q * x, -q * y);
    layer.ctx.transform(ax - e, ay - f, cx - e, cy - f, e, f);
    layer.ctx.imageSmoothingQuality = "high";
    lay(layer.ctx, body);
    // Less than that is not seen.
    if (blur * q > 0.3) layer = this.#softened(layer, blur * q);
    const { ctx } = layer;
    ctx.setTransform(q, 0, 0, q, -q * x, -q * y);
    const gradient = ctx.createLinearGradient(...fade.from, ...fade.to);
    for (const [at, alpha] of fade.stops) gradient.addColorStop(at, `rgba(0, 0, 0, ${alpha})`);
    ctx.fillStyle = gradient;
    ctx.globalCompositeOperation = "destination-in";
    ctx.fillRect(x, y, ctx.canvas.width / q, ctx.canvas.height / q);
    return layer;
  }

  release(): void {
    this.#made.forEach(free);
  }
}

function free(canvas: HTMLCanvasElement): void {
  canvas.width = canvas.height = 0;
}

/** How a reflection scales and moves what lies along an axis, and the middle and half of the length of its box there. */
interface Axis {
  s: number;
  t: number;
  middle: number;
  half: number;
}

/** A reflection in device pixels. */
interface Mirror {
  /** Where it puts a point of the object, and where a point of it comes from. */
  to(x: number, y: number): Point;
  back(x: number, y: number): Point;
  blur: number;
  fade: { from: Point; to: Point; stops: [at: number, alpha: number][] };
}

/** The reflection of an object that has its corners at `corners`, where the page has `unit` device pixels for each of its own. */
function mirrorOf({ turn, scale, about, by, blur, fade }: Reflection, corners: Point[], unit: number): Mirror {
  const [cos, sin] = [Math.cos(turn), Math.sin(turn)];
  const onAxes = (x: number, y: number): Point => [cos * x + sin * y, cos * y - sin * x];
  const onPage = (u: number, v: number): Point => [cos * u - sin * v, sin * u + cos * v];
  const turned = corners.map(([x, y]) => onAxes(x, y));
  // Along an axis a point goes to `s` times its place and `t` further, and so does the box.
  const [u, v] = ([0, 1] as const).map((axis) => {
    const [s, all] = [scale[axis], turned.map((point) => point[axis])];
    const [middle, half] = [(Math.min(...all) + Math.max(...all)) / 2, (Math.max(...all) - Math.min(...all)) / 2];
    const t = (middle + about[axis] * half) * (1 - s) + by[axis] * unit;
    return { s, t, middle: s * middle + t, half: Math.abs(s) * half };
  }) as [Axis, Axis];
  // It fades from the one end of its box to the other, through the middle.
  const [fx, fy] = [Math.cos(fade.turn), Math.sin(fade.turn)];
  const half = Math.abs(fx) * u.half + Math.abs(fy) * v.half;
  const end = (side: number): Point => onPage(u.middle + side * half * fx, v.middle + side * half * fy);
  return {
    to(x, y) {
      const [a, b] = onAxes(x, y);
      return onPage(a * u.s + u.t, b * v.s + v.t);
    },
    back(x, y) {
      const [a, b] = onAxes(x, y);
      return onPage((a - u.t) / u.s, (b - v.t) / v.s);
    },
    blur: blur * unit,
    fade: { from: end(-1), to: end(1), stops: fade.stops },
  };
}

/** The browser has no memory left for a canvas. */
class NoCanvas extends Error {}

/**
 * Draw on `ctx` the object that `draw` draws, with its `effects`. It has only its shadow
 * where the size of the canvas is not known, the page has no canvas for that, or this paint
 * has made too many.
 */
export function drawWithEffects(
  ctx: CanvasRenderingContext2D,
  effects: Effects,
  { w, h, pen, ink }: Extent,
  draw: (ctx: CanvasRenderingContext2D) => void,
  allowance: Allowance,
): void {
  const { width, height } = ctx.canvas;
  const m = ctx.getTransform();
  const unit = Math.sqrt(Math.abs(m.a * m.d - m.b * m.c));
  const onPage = (x: number, y: number): Point => [m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f];
  const { glow, reflection } = effects;
  const onDevice = (shadow?: Shadow): Shadow | undefined =>
    shadow && { color: shadow.color, dx: shadow.dx * unit, dy: shadow.dy * unit, blur: shadow.blur * unit };
  const [shadow, innerShadow] = [onDevice(effects.shadow), onDevice(effects.innerShadow)];
  const plain = (): void => {
    ctx.save();
    cast(ctx, shadow);
    draw(ctx);
    ctx.restore();
  };
  if (!(width > 0 && height > 0) || !spend(allowance, 0)) return plain();
  const [glowing, softEdge] = [(glow?.radius ?? 0) * unit, (effects.softEdge ?? 0) * unit];
  const outline = [onPage(-pen, -pen), onPage(w + pen, -pen), onPage(w + pen, h + pen), onPage(-pen, h + pen)];
  const mirror = reflection && mirrorOf(reflection, outline, unit);

  // Where the object is and glows, and what of that the page shows, or shows the shadow or
  // the reflection of.
  const object = grown(boxOf([-ink, -ink, w + ink, h + ink], onPage), glowing + 1);
  const page: Rect = [0, 0, width, height];
  const seen = [page];
  if (shadow) {
    const { dx, dy, blur } = shadow;
    seen.push(grown(boxOf(page, (x, y) => [x - dx, y - dy]), 1.5 * blur));
  }
  // What is blurred into the page belongs to it.
  const shining = grown(page, mirror ? BLUR_REACH * mirror.blur : 0);
  if (mirror) seen.push(boxOf(shining, mirror.back));
  const parts = seen.map((part) => common(object, part)).filter(isRect);
  if (parts.length === 0) return;
  const rect = parts.reduce(around);

  const layers = new Layers(draw, m, allowance);
  try {
    const body = layers.body(rect, 1, DETAIL_PIXELS, softEdge, innerShadow);
    if (glow && glowing > 0) layers.glow(body, rect, softEdge, glowing, glow.color, glow.alpha);
    const reflected = mirror ? common(shining, grown(boxOf(rect, mirror.to), BLUR_REACH * mirror.blur)) : page;
    const behind = mirror && isRect(reflected) && layers.reflection(body, reflected, mirror);
    ctx.save();
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    if (behind) lay(ctx, behind);
    cast(ctx, shadow);
    lay(ctx, body);
    ctx.restore();
  } catch (error) {
    if (!(error instanceof NoCanvas)) throw error;
    plain();
  } finally {
    layers.release();
  }
}

/** Have what is drawn on `ctx` from now on cast `shadow`, if there is one. */
function cast(ctx: CanvasRenderingContext2D, shadow?: Shadow): void {
  if (!shadow) return;
  ctx.shadowColor = shadow.color;
  ctx.shadowOffsetX = shadow.dx;
  ctx.shadowOffsetY = shadow.dy;
  ctx.shadowBlur = shadow.blur;
}

/** Draw `layer` on the page, in device pixels. */
function lay(ctx: CanvasRenderingContext2D, { ctx: { canvas }, x, y, q }: Layer): void {
  ctx.drawImage(canvas, x, y, canvas.width / q, canvas.height / q);
}
