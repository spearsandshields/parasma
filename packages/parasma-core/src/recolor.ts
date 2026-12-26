/**
 * The colours that a document gives a picture in place of its own (the effects of
 * `a:blip`, ECMA-376 §20.1.8.13). The engine reads them and names them; the page, which
 * has the pixels, changes these once for each picture and keeps the result with it.
 */

/** What becomes of the colours, from 0 to 255, in the order of the members. The engine writes it as JSON (`Recolor` in engine/images.rs). */
export interface Recolor {
  /** Pixels of the colour `from` become `to`, which has an opacity (`a:clrChange`, §20.1.8.16). */
  from?: number[];
  to?: number[];
  /** Each pixel has a grey as light as it is (`a:grayscl`, §20.1.8.34). */
  gray?: boolean;
  /** White from this lightness on, 0 to 1, and black below it (`a:biLevel`, §20.1.8.11). */
  threshold?: number;
  /** From the first colour, for black, to the second, for white (`a:duotone`, §20.1.8.23). */
  duotone?: [number[], number[]];
  /** Lighter or darker and with more or less contrast, each from -1 to 1 (`a:lum`, §20.1.8.42). */
  bright?: number;
  contrast?: number;
}

/**
 * How far a channel may be from that of the colour that `a:clrChange` names, as a decoder
 * and the colour profile of a picture round. Guessed.
 */
const SAME = 3;

/**
 * Give the pixels `px` (red, green, blue, opacity) other colours.
 *
 * Guessed, as the standard names no colour space: all of it is on the sRGB values. The
 * lightness of a pixel is its ITU-R BT.601 luma, as for the `a:gray` of a colour. Contrast
 * moves a channel from or to the middle, and half of the brightness is added before that
 * and half after, so that 100 % of it is white and -100 % black whatever the contrast.
 */
export function recolorPixels(px: Uint8ClampedArray, recolor: Recolor): void {
  const { from, to, gray, threshold, duotone, bright = 0, contrast = 0 } = recolor;
  const gain = contrast > 0 ? 1 / Math.max(1 - contrast, 1 / 255) : 1 + contrast;
  const lit = (channel: number): number => (((channel / 255 + bright / 2 - 0.5) * gain + 0.5 + bright / 2) * 255);
  const [dark, light] =
    duotone ?? (gray || threshold !== undefined ? [[0, 0, 0], [255, 255, 255]] : [undefined, undefined]);
  // What each of the 256 values of the lightness, or else of a channel, becomes.
  const table = new Uint8ClampedArray(3 * 256);
  for (let v = 0; v < 256; v++) {
    const share = threshold === undefined ? v / 255 : v / 255 >= threshold ? 1 : 0;
    for (let c = 0; c < 3; c++) table[3 * v + c] = lit(dark ? dark[c]! + (light[c]! - dark[c]!) * share : v);
  }
  for (let i = 0; i < px.length; i += 4) {
    let [r, g, b] = [px[i]!, px[i + 1]!, px[i + 2]!];
    if (from && to && Math.abs(r - from[0]!) <= SAME && Math.abs(g - from[1]!) <= SAME && Math.abs(b - from[2]!) <= SAME) {
      [r, g, b] = [to[0]!, to[1]!, to[2]!];
      px[i + 3] = (px[i + 3]! * to[3]!) / 255;
    }
    if (dark) r = g = b = Math.round((299 * r + 587 * g + 114 * b) / 1000);
    px[i] = table[3 * r]!;
    px[i + 1] = table[3 * g + 1]!;
    px[i + 2] = table[3 * b + 2]!;
  }
}

/** What a paint may still spend on the pixels that it makes itself. An empty one is a new paint's. */
export interface Allowance {
  pixels?: number;
}

/**
 * The most pixels that a paint makes. Past it, pictures keep their own colours and objects
 * have no effects.
 */
const PAINT_PIXELS = 2 ** 26;

/** Take `pixels` of `allowance`. False if there is nothing left. */
export function spend(allowance: Allowance, pixels: number): boolean {
  const left = allowance.pixels ?? PAINT_PIXELS;
  if (left <= 0) return false;
  allowance.pixels = left - pixels;
  return true;
}

/**
 * The most pixels of one picture whose colours are changed: those of a slide on a screen
 * of four thousand a side. What would have more is made smaller first.
 */
const PICTURE_PIXELS = 2 ** 23;
/** The most pixels that are kept of all of them, 256 MiB. */
const KEPT_PIXELS = 2 ** 26;

interface Kept {
  source: ImageBitmap;
  canvas: HTMLCanvasElement;
}
/** By the number of the bitmap, how often it is halved, and the change, the one drawn last at the end. */
const kept = new Map<string, Kept>();
const numbers = new WeakMap<ImageBitmap, number>();
let nextNumber = 0;
let keptPixels = 0;

function drop(key: string, { canvas }: Kept): void {
  keptPixels -= canvas.width * canvas.height;
  canvas.width = canvas.height = 0;
  kept.delete(key);
}

/** Let go of the pictures that were made of bitmaps which are closed by now. */
export function forgetClosedPictures(): void {
  for (const [key, entry] of kept) if (entry.source.width === 0) drop(key, entry);
}

/**
 * `source` in the colours that the text `recolor` says, or itself where `allowance` is
 * used up or the page has no canvas for it. Each of its pixels takes `shown` of the page's.
 */
export function recolored(source: ImageBitmap, recolor: string, shown: number, allowance: Allowance): ImageBitmap | HTMLCanvasElement {
  let number = numbers.get(source);
  if (number === undefined) numbers.set(source, (number = nextNumber++));
  const change = JSON.parse(recolor) as Recolor;
  // As large as it is shown, by halves, so that a zoom makes few of them. Not where single
  // colours count: an edge that is made smaller has others.
  const whole = change.from || change.threshold !== undefined || !(shown > 0);
  const halves = whole ? 0 : Math.max(0, Math.floor(-Math.log2(shown)));
  const key = `${number} ${halves} ${recolor}`;
  const known = kept.get(key);
  if (known) {
    kept.delete(key);
    kept.set(key, known);
    return known.canvas;
  }
  const scale = Math.min(2 ** -halves, Math.sqrt(PICTURE_PIXELS / (source.width * source.height)));
  const [width, height] = [source.width, source.height].map((side) => Math.max(1, Math.floor(side * scale))) as [number, number];
  if (!spend(allowance, width * height)) return source;
  // The pixels are read back from one in memory. The one that is kept is not.
  const [canvas, work] = [document.createElement("canvas"), document.createElement("canvas")];
  canvas.width = work.width = width;
  canvas.height = work.height = height;
  const [to, from] = [canvas.getContext("2d"), work.getContext("2d", { willReadFrequently: true })];
  if (!to || !from) return source;
  from.imageSmoothingQuality = "high";
  from.drawImage(source, 0, 0, width, height);
  const image = from.getImageData(0, 0, width, height);
  work.width = work.height = 0;
  recolorPixels(image.data, change);
  to.putImageData(image, 0, 0);
  kept.set(key, { source, canvas });
  keptPixels += width * height;
  for (const [old, entry] of kept) {
    if (keptPixels <= KEPT_PIXELS || old === key) break;
    drop(old, entry);
  }
  return canvas;
}
