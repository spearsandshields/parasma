/** The bounds on the canvases that the effects of an object need, over fake ones. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { drawWithEffects, type Effects } from "./effects";
import type { Allowance } from "./recolor";

/** The canvases made, the most pixels of all that were there at once, and the longest side of any. */
let made: { width: number; height: number }[];
let most: number;
let longest: number;
/** What the page has a context for: every canvas, or none. */
let hasMemory: boolean;

const context = (canvas: unknown, matrix = [1, 0, 0, 1, 0, 0]) => {
  const [a, b, c, d, e, f] = matrix;
  const drawn: unknown[] = [];
  let depth = 0;
  return {
    canvas, drawn,
    depth: () => depth,
    save: () => void depth++,
    restore: () => void depth--,
    getTransform: () => ({ a, b, c, d, e, f }),
    setTransform() {},
    transform() {},
    fillRect() {},
    createLinearGradient: () => ({ addColorStop() {} }),
    drawImage: (image: unknown) => drawn.push(image),
  };
};

beforeEach(() => {
  made = [];
  most = longest = 0;
  hasMemory = true;
  vi.stubGlobal("document", {
    createElement: () => {
      const canvas = {
        width: 0,
        height: 0,
        getContext() {
          longest = Math.max(longest, canvas.width, canvas.height);
          most = Math.max(most, made.reduce((sum, { width, height }) => sum + width * height, 0));
          return hasMemory ? context(canvas) : null;
        },
      };
      made.push(canvas);
      return canvas;
    },
  });
});
afterEach(() => void vi.unstubAllGlobals());

const PAGE = { width: 2560, height: 1600 };
const GLOW: Effects = { glow: { color: "#ff0000", alpha: 0.5, radius: 24 } };
/** One that lies below the object, upside down, and fades out downwards. */
const reflection = (blur = 0, scale: [number, number] = [1, -1]): Effects => ({
  reflection: { turn: 0, scale, about: [-1, 1], by: [0, 0], blur, fade: { turn: Math.PI / 2, stops: [[0, 0.5], [1, 0]] } },
});

/** Draw an object of 100 by 50 at `x`, `y` on the page, `zoom` times as large. How often it is drawn on the page itself, what it casts there, and how often its result. */
const paint = (effects: Effects, { x = 100, y = 100, zoom = 1, allowance = {} as Allowance } = {}) => {
  const page = context(PAGE, [zoom, 0, 0, zoom, x, y]);
  let plain = 0;
  let casts: string | undefined;
  drawWithEffects(page as unknown as CanvasRenderingContext2D, effects, { w: 100, h: 50, pen: 1, ink: 1 }, (on) => {
    if ((on as unknown) !== page) return;
    plain++;
    casts = on.shadowColor;
  }, allowance);
  expect(page.depth(), "the state of the page is as it was").toBe(0);
  return { plain, composed: page.drawn.length, casts };
};

describe("an object with effects", () => {
  it("has canvases of a bounded size at any zoom and any radius, and gives them back", () => {
    for (const radius of [0.01, 24, 1e4, 1e10]) {
      for (const zoom of [1, 32, 1e4]) {
        made = [];
        most = 0;
        const innerShadow = { color: "#000", dx: radius, dy: 0, blur: radius };
        const effects: Effects = { glow: { color: "#ff0000", alpha: 1, radius }, softEdge: radius, innerShadow, ...reflection(radius, [1, -radius]) };
        expect(paint(effects, { zoom }).plain, `radius ${radius} at ${zoom}`).toBe(0);
        expect(most).toBeLessThan(2 ** 25);
        expect(longest).toBeLessThanOrEqual(2 ** 14);
        expect(made.map(({ width, height }) => width * height)).toEqual(made.map(() => 0));
      }
    }
  });

  it("has only its shadow where the page has no memory for a canvas, or once there are too many", () => {
    const shadow = { color: "#123456", dx: 3, dy: 0, blur: 0 };
    expect(paint({ ...GLOW, shadow }, { allowance: { pixels: 0 } })).toEqual({ plain: 1, composed: 0, casts: "#123456" });
    hasMemory = false;
    expect(paint({ ...GLOW, shadow })).toEqual({ plain: 1, composed: 0, casts: "#123456" });
    expect(paint(GLOW)).toEqual({ plain: 1, composed: 0 });
  });

  it("is drawn plain once the paint has made too many canvases", () => {
    const allowance: Allowance = {};
    const all = Array.from({ length: 5000 }, () => paint(GLOW, { allowance }));
    const composed = all.findIndex(({ plain }) => plain === 1);
    expect(composed).toBeGreaterThan(200);
    expect(made.length).toBeLessThan(1100);
    expect(all.slice(composed)).toEqual(all.slice(composed).map(() => ({ plain: 1, composed: 0 })));
  });

  it("is not drawn out of view, but its glow and its shadow are that reach into it", () => {
    const shadow = { color: "#000", dx: 300, dy: 0, blur: 0 };
    expect(paint(GLOW, { x: -200 })).toEqual({ plain: 0, composed: 0 });
    expect(made).toEqual([]);
    expect(paint(GLOW, { x: -115 }).composed).toBe(1);
    expect(paint({ ...GLOW, shadow }, { x: -200 }).composed).toBe(1);
    expect(paint({ ...GLOW, shadow }, { x: -500 }).composed).toBe(0);
  });

  it("has its reflection on a page that shows only that", () => {
    // The object ends 51 below `y`, so above the page, and its reflection 52 further down.
    expect(paint(GLOW, { y: -90 })).toEqual({ plain: 0, composed: 0 });
    expect(paint(reflection(), { y: -90 }).composed).toBe(2);
    expect(paint(reflection(), { y: -120 }).composed).toBe(0);
  });
});
