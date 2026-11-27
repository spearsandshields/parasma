/**
 * A replayed shadow is scaled by the transform it draws under.
 *
 * `shadowOffsetX`, `shadowOffsetY` and `shadowBlur` are the only canvas
 * lengths the current transform does NOT apply. The display list records them
 * in the coordinates the engine drew in, like every other length, so the
 * replay must convert them by the scale of the context's own transform — the
 * zoom, and the device-pixel ratio folded into it — or a shadow draws the
 * same size at every zoom: a sixth of its proper size at 600 %.
 *
 * The Rust `CanvasPainter::device` (engine/paint.rs) does the same for the
 * in-process canvas, so the two paths put a shadow in the same place. The
 * conversion is `sqrt(|det|)` of the matrix, which a rotation or a flip
 * leaves alone, so a turned object's shadow keeps its size.
 */
import { describe, expect, it } from "vitest";
import { OP_SET_SHADOW_BLUR, OP_SET_SHADOW_COLOR, OP_SET_SHADOW_OFFSET_X, OP_SET_SHADOW_OFFSET_Y, replayDisplayList } from "./replay";

/** A 2-D transform as the context's `getTransform` reports it. */
type Matrix = { a: number; b: number; c: number; d: number };

/** What a context was left holding after a replay. */
type ShadowState = { color: string; offsetX: number; offsetY: number; blur: number };

/**
 * Replay "set a black shadow 4 px right, 3 px down, 10 px of blur" onto a
 * context whose transform is `m` (or which cannot report one), and return
 * what it was left holding.
 */
function replayShadow(m: Matrix | undefined): ShadowState {
  const state: ShadowState = { color: "", offsetX: 0, offsetY: 0, blur: 0 };
  const ctx = {
    getTransform: m && (() => m),
    set shadowColor(v: string) {
      state.color = v;
    },
    set shadowOffsetX(v: number) {
      state.offsetX = v;
    },
    set shadowOffsetY(v: number) {
      state.offsetY = v;
    },
    set shadowBlur(v: number) {
      state.blur = v;
    },
  } as unknown as CanvasRenderingContext2D;
  const opcodes = Float64Array.from([
    OP_SET_SHADOW_COLOR,
    0,
    OP_SET_SHADOW_OFFSET_X,
    4,
    OP_SET_SHADOW_OFFSET_Y,
    3,
    OP_SET_SHADOW_BLUR,
    10,
  ]);
  replayDisplayList(ctx, opcodes, ["#000000"], new Map());
  return state;
}

const identity: Matrix = { a: 1, b: 0, c: 0, d: 1 };

describe("a replayed shadow in device pixels", () => {
  it("passes through at 100 % zoom", () => {
    expect(replayShadow(identity)).toEqual({ color: "#000000", offsetX: 4, offsetY: 3, blur: 10 });
  });

  it("scales with the zoom, so it grows with what it shadows", () => {
    expect(replayShadow({ ...identity, a: 2, d: 2 })).toEqual({ color: "#000000", offsetX: 8, offsetY: 6, blur: 20 });
    expect(replayShadow({ ...identity, a: 0.5, d: 0.5 })).toEqual({ color: "#000000", offsetX: 2, offsetY: 1.5, blur: 5 });
  });

  it("keeps its size under a rotation or a flip, which do not scale", () => {
    const quarter: Matrix = { a: 0, b: 2, c: -2, d: 0 };
    expect(replayShadow(quarter)).toEqual({ color: "#000000", offsetX: 8, offsetY: 6, blur: 20 });
    const flipped: Matrix = { a: -2, b: 0, c: 0, d: 2 };
    expect(replayShadow(flipped)).toEqual({ color: "#000000", offsetX: 8, offsetY: 6, blur: 20 });
  });

  it("leaves the length alone when the transform cannot be read or has collapsed", () => {
    expect(replayShadow(undefined)).toEqual({ color: "#000000", offsetX: 4, offsetY: 3, blur: 10 });
    const collapsed: Matrix = { a: 0, b: 0, c: 0, d: 0 };
    expect(replayShadow(collapsed)).toEqual({ color: "#000000", offsetX: 4, offsetY: 3, blur: 10 });
  });

  it("clears to zero without asking the transform", () => {
    const asked: string[] = [];
    const state = { offsetX: -1, blur: -1 };
    const ctx = {
      getTransform: () => {
        asked.push("getTransform");
        return identity;
      },
      set shadowColor(_v: string) {},
      set shadowOffsetX(v: number) {
        state.offsetX = v;
      },
      set shadowOffsetY(_v: number) {},
      set shadowBlur(v: number) {
        state.blur = v;
      },
    } as unknown as CanvasRenderingContext2D;
    replayDisplayList(ctx, Float64Array.from([OP_SET_SHADOW_OFFSET_X, 0, OP_SET_SHADOW_BLUR, 0]), [], new Map());
    expect(state).toEqual({ offsetX: 0, blur: 0 });
    expect(asked).toEqual([]);
  });
});
