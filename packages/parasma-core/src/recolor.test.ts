/** What the colour changes of a picture do to its pixels, and what is kept of the result. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { forgetClosedPictures, recolored, recolorPixels, type Recolor } from "./recolor";
import { OP_DRAW_IMAGE_RECOLORED, replayDisplayList } from "./replay";

const BLACK = [0, 0, 0, 255];
const WHITE = [255, 255, 255, 255];
const RED = [255, 0, 0, 255];
const GREY = [128, 128, 128, 255];

/** `pixels` in the colours of `recolor`. */
const after = (recolor: Recolor, ...pixels: number[][]): number[][] => {
  const px = Uint8ClampedArray.from(pixels.flat());
  recolorPixels(px, recolor);
  return pixels.map((_, i) => [...px.slice(4 * i, 4 * i + 4)]);
};

describe("recolorPixels", () => {
  it("makes greys as light as the colours, and keeps the opacity", () => {
    expect(after({ gray: true }, WHITE, RED, [0, 255, 0, 40])).toEqual([WHITE, [76, 76, 76, 255], [150, 150, 150, 40]]);
  });

  it("makes black and white at a lightness", () => {
    expect(after({ threshold: 0.5 }, BLACK, RED, GREY, WHITE)).toEqual([BLACK, BLACK, WHITE, WHITE]);
    expect(after({ threshold: 0.25 }, BLACK, RED)).toEqual([BLACK, WHITE]);
  });

  it("goes from the first of two tones for black to the second for white", () => {
    const duotone: [number[], number[]] = [[10, 20, 30], [210, 120, 30]];
    expect(after({ duotone }, BLACK, WHITE, [51, 51, 51, 255])).toEqual([[10, 20, 30, 255], [210, 120, 30, 255], [50, 40, 30, 255]]);
  });

  it("makes one colour transparent, or another one, and leaves the rest", () => {
    expect(after({ from: [255, 255, 255], to: [255, 255, 255, 0] }, WHITE, [253, 254, 255, 255], RED, GREY)).toEqual([
      [255, 255, 255, 0], [255, 255, 255, 0], RED, GREY,
    ]);
    expect(after({ from: [255, 0, 0], to: [0, 0, 255, 255] }, RED)).toEqual([[0, 0, 255, 255]]);
  });

  it("makes a picture lighter, darker, flatter and harder", () => {
    expect(after({ bright: 1 }, BLACK, RED)).toEqual([WHITE, WHITE]);
    expect(after({ bright: -1, contrast: 0.5 }, WHITE, RED)).toEqual([BLACK, BLACK]);
    expect(after({ contrast: -1 }, BLACK, WHITE)).toEqual([GREY, GREY]);
    expect(after({ contrast: 1 }, [120, 135, 0, 255])).toEqual([[0, 255, 0, 255]]);
    expect(after({}, RED, GREY)).toEqual([RED, GREY]);
  });
});

describe("a picture in other colours", () => {
  /** Every canvas made, the ones in memory for a read included. */
  let made: { width: number; height: number }[];
  const picture = (width: number, height: number) => ({ width, height }) as unknown as ImageBitmap;
  const GRAY = '{"gray":true}';

  beforeEach(() => {
    made = [];
    const ctx = {
      drawImage: () => {},
      getImageData: () => ({ data: Uint8ClampedArray.from(RED) }),
      putImageData: () => {},
    };
    vi.stubGlobal("document", {
      createElement: () => {
        const canvas = { width: 0, height: 0, getContext: () => ctx };
        made.push(canvas);
        return canvas;
      },
    });
  });
  afterEach(() => void vi.unstubAllGlobals());

  it("is drawn in place of the picture, with the same part of it", () => {
    const own = picture(40, 20);
    const drawn: unknown[][] = [];
    const ctx = { drawImage: (...args: unknown[]) => drawn.push(args), getTransform: () => ({ a: 1, b: 0, c: 0, d: 1 }) } as unknown as CanvasRenderingContext2D;
    const stream = Float64Array.from([OP_DRAW_IMAGE_RECOLORED, 0, 1, 0.5, 0, 0.5, 1, 7, 8, 90, 100]);
    replayDisplayList(ctx, stream, ["rId7", GRAY], new Map([["rId7", own]]));
    expect(drawn).toEqual([[recolored(own, GRAY, 5, {}), 20, 0, 20, 20, 7, 8, 90, 100]]);
    expect(drawn[0]![0]).not.toBe(own);
  });

  it("is made once for each picture and change, until the picture is closed", () => {
    const [one, two] = [picture(40, 20), picture(40, 20)];
    const first = recolored(one, GRAY, 1, {});
    expect(recolored(one, GRAY, 1, {})).toBe(first);
    expect(recolored(two, GRAY, 1, {})).not.toBe(first);
    expect(recolored(one, '{"threshold":0.5}', 1, {})).not.toBe(first);
    (one as { width: number }).width = 0; // what `close()` does to a bitmap
    forgetClosedPictures();
    expect(first.width).toBe(0);
    expect(recolored(two, GRAY, 1, {}).width).toBe(40);
  });

  it("has a bounded size, and all that are kept have too", () => {
    const huge = recolored(picture(20_000, 5_000), GRAY, 1, {});
    expect(huge.width / huge.height).toBeCloseTo(4, 2);
    expect(huge.width * huge.height).toBeLessThanOrEqual(2 ** 23);
    for (let i = 0; i < 40; i++) recolored(picture(20_000, 5_000), GRAY, 1, {});
    expect(made.reduce((sum, { width, height }) => sum + width * height, 0)).toBeLessThanOrEqual(2 ** 26);
  });

  it("is made as large as it is shown, and again only where that doubles", () => {
    const large = picture(4000, 2000);
    const shown = (at: number) => recolored(large, GRAY, at, {});
    expect([1, 0.5, 0.3, 0.05].map((at) => shown(at).width)).toEqual([4000, 2000, 2000, 250]);
    expect(shown(0.26)).toBe(shown(0.5));
    // A page of many photographs, each of 24 megapixels, has them all.
    const allowance = {};
    const photos = Array.from({ length: 40 }, () => picture(6000, 4000));
    expect(photos.filter((photo) => recolored(photo, GRAY, 0.05, allowance) === photo)).toEqual([]);
    // One colour of a picture is looked for before that is made smaller.
    expect(recolored(large, '{"from":[0,0,0],"to":[0,0,0,0]}', 0.05, {}).width).toBe(4000);
  });

  it("stays as it was once a paint has made too many of them", () => {
    const allowance = { pixels: 1 };
    const [one, two] = [picture(40, 20), picture(40, 20)];
    expect(recolored(one, GRAY, 1, allowance)).not.toBe(one);
    expect(recolored(two, GRAY, 1, allowance)).toBe(two);
    expect(recolored(one, GRAY, 1, allowance)).not.toBe(one);
  });
});
