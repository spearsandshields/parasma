/**
 * grid-comments.test.ts — which comments the grid tells of as the pointer goes over it (node
 * env), and when it takes that back.
 */
import { afterEach, beforeEach, expect, it } from "vitest";
import {
  countingElement,
  countingScope,
  fakeKernel,
  fakeViewer,
  installGlobals,
  settleTasks,
  type InstalledGlobals,
} from "./leak-harness";
import { DomGridAdapter } from "./dom-grid-adapter";
import type { Kernel } from "@parasma/headless";
import type { Viewer } from "@parasma/core";

let globals: InstalledGlobals;
beforeEach(() => {
  globals = installGlobals();
});
afterEach(() => globals.restore());

/**
 * A grid of 1000 by 700 px, scrolled to 30, 40, whose cells of 100 px have a comment each up to
 * the fifth column: the number of the column. `told` is what it has told of, by the number.
 */
async function opened() {
  const kernel = fakeKernel();
  const [windowEl, canvas] = [countingElement(), countingElement()];
  Object.assign(windowEl, { clientWidth: 1000, clientHeight: 700, scrollTo() {} });
  Object.assign(canvas, { getContext: () => null });
  /** Answers that wait until they are let go. */
  const held: Array<() => void> = [];
  const state = { hold: false };
  const asked: unknown[] = [];
  kernel.exec.mockImplementation(async (id: string, arg: unknown) => {
    if (id === "grid.extent") return { width: 5000, height: 9000 };
    if (id === "cursor.resolve") return "cell";
    if (id !== "comments.ofCell") return undefined;
    asked.push(arg);
    if (state.hold) await new Promise<void>((go) => held.push(go));
    const col = Math.floor((arg as { x: number }).x / 100);
    return col < 5 ? { comments: [{ id: col }], x: col * 100, y: 0, w: 100, h: 20 } : null;
  });
  const told: unknown[] = [];
  const grid = new DomGridAdapter({
    onComments: (at) => told.push(at && [at.comments[0]?.id, at.x, at.w]),
    kernel: kernel as unknown as Kernel,
    scope: countingScope(),
    viewer: fakeViewer() as unknown as Viewer,
    gridviewEl: windowEl as unknown as HTMLElement,
    gridCanvasEl: canvas as unknown as HTMLCanvasElement,
    gridSpacerEl: countingElement() as unknown as HTMLElement,
    viewerEl: countingElement() as unknown as HTMLElement,
  });
  kernel.emitBus("grid:mode-changed", { mode: "grid" });
  kernel.emitBus("grid:resetup", { sheet: 2 });
  await settleTasks();
  const at = (x: number, more = {}) => ({ button: 0, pointerId: 1, clientX: x, clientY: 5, pointerType: "mouse", ...more });
  const moveTo = async (x: number) => {
    canvas.dispatch("pointermove", at(x));
    globals.raf.flush();
    await settleTasks();
  };
  /** What was told since the last time. */
  const said = () => told.splice(0);
  return { grid, kernel, canvas, windowEl, asked, held, state, at, moveTo, said };
}

it("tells of the comments of the cell under the pointer, and once when that has left", async () => {
  const { asked, moveTo, said, canvas, at } = await opened();
  await moveTo(250);
  expect(said()).toEqual([[2, 200, 100]]);
  expect(asked.at(-1)).toEqual({ page: 2, x: 250, y: 5, scrollX: 0, scrollY: 0 });
  await moveTo(650);
  await moveTo(750);
  expect(said()).toEqual([null]);
  await moveTo(150);
  canvas.dispatch("pointerleave", at(150));
  expect(said()).toEqual([[1, 100, 100], null]);
});

it("takes them back once more when the sheet moves after the pointer has gone over to them", async () => {
  const { canvas, windowEl, at, moveTo, said } = await opened();
  await moveTo(150);
  canvas.dispatch("pointerleave", at(150));
  said();
  windowEl.dispatch("scroll", {});
  windowEl.dispatch("scroll", {});
  expect(said()).toEqual([null]);
});

it("takes it back when the sheet moves, is zoomed, goes away or is dragged over", async () => {
  const { grid, kernel, canvas, windowEl, at, moveTo, said } = await opened();
  const moves: Record<string, () => void> = {
    scroll: () => windowEl.dispatch("scroll", {}),
    zoom: () => kernel.emitBus("zoom:changed", { scale: 1.5, gesturing: false }),
    "a gesture": () => kernel.emitBus("zoom:changed", { scale: 2, gesturing: true }),
    "its end": () => kernel.emitBus("zoom:changed", { scale: 1, gesturing: false }),
    "another sheet": () => kernel.emitBus("grid:resetup", { sheet: 3 }),
    "another document": () => grid.clear(),
  };
  for (const [name, move] of Object.entries(moves)) {
    if (name === "its end") {
      await moveTo(150);
      expect(said(), "no cell stays where it is in a gesture").toEqual([]);
      move();
      await settleTasks();
      continue;
    }
    await moveTo(150);
    expect(said(), name).toHaveLength(1);
    move();
    expect(said(), name).toEqual([null]);
    await settleTasks();
  }
  await moveTo(150);
  said();
  canvas.dispatch("pointerdown", at(150));
  canvas.dispatch("pointermove", at(152));
  expect(said(), "a click that shakes a little").toEqual([]);
  canvas.dispatch("pointermove", at(170));
  expect(said()).toEqual([null]);
  canvas.dispatch("pointerup", at(170));
  await moveTo(150);
  kernel.emitBus("grid:mode-changed", { mode: "pages" });
  expect(said().at(-1)).toBeNull();
});

it("tells nothing that comes too late", async () => {
  const { state, held, moveTo, said, windowEl, grid, canvas, at } = await opened();
  state.hold = true;
  await moveTo(150);
  await moveTo(250);
  held[1]!();
  await settleTasks();
  held[0]!();
  await settleTasks();
  expect(said(), "only the last cell counts").toEqual([[2, 200, 100]]);
  await moveTo(350);
  windowEl.dispatch("scroll", {});
  held[2]!();
  await settleTasks();
  expect(said(), "the sheet was scrolled meanwhile").toEqual([null]);
  canvas.dispatch("pointerdown", at(150, { pointerType: "touch" }));
  grid.destroy();
  held[3]!();
  await settleTasks();
  expect(said()).toEqual([]);
});

it("tells of what a finger touches, and keeps it when that is lifted", async () => {
  const { canvas, at, said } = await opened();
  const touch = { pointerType: "touch" };
  const tap = async (x: number) => {
    for (const type of ["pointerdown", "pointerup", "pointerleave"]) canvas.dispatch(type, at(x, touch));
    await settleTasks();
    return said();
  };
  expect(await tap(150)).toEqual([[1, 100, 100]]);
  expect(await tap(650)).toEqual([null]);
});
