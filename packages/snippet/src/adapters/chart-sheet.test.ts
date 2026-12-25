/**
 * chart-sheet.test.ts — where a chart sheet lies in the grid's window (node env): in the
 * middle while it is smaller than that, and never with room to scroll beside it.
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

/** A window of 1000 by 700 px on a sheet of 600 by 400. */
async function shown(kind: "cells" | "chart") {
  const kernel = fakeKernel();
  const viewer = fakeViewer();
  const [windowEl, canvas, spacer] = [countingElement(), countingElement(), countingElement()];
  Object.assign(windowEl, {
    clientWidth: 1000,
    clientHeight: 700,
    scrollTo(left: number, top: number) {
      Object.assign(windowEl, { scrollLeft: Math.max(0, left), scrollTop: Math.max(0, top) });
    },
  });
  Object.assign(canvas, {
    getContext: () => null,
    getBoundingClientRect: () => ({ left: 0, top: 0, width: 1000, height: 700 }),
  });
  let scroll = { x: 0, y: 0 };
  kernel.exec.mockImplementation(async (id: string, arg: unknown) => {
    if (id === "grid.extent") return { width: 600, height: 400 };
    if (id === "grid.scrollFor") return scroll;
    if (id === "grid.saveScroll") scroll = arg as typeof scroll;
    return undefined;
  });
  new DomGridAdapter({
    kernel: kernel as unknown as Kernel,
    scope: countingScope(),
    viewer: viewer as unknown as Viewer,
    gridviewEl: windowEl as unknown as HTMLElement,
    gridCanvasEl: canvas as unknown as HTMLCanvasElement,
    gridSpacerEl: spacer as unknown as HTMLElement,
    viewerEl: countingElement() as unknown as HTMLElement,
  });
  const sheet = { name: "S", firstPage: 0, pageCount: 1, maxRow: 0, state: "visible", tabColor: null };
  const at = async (scale: number, gesturing = false) => {
    kernel.emitBus("zoom:changed", { scale, gesturing });
    await settleTasks();
    const [, , x, y] = viewer.paintGridViewport.mock.lastCall!;
    return { x, y, room: [spacer.style.width, spacer.style.height] };
  };
  kernel.emitBus("grid:mode-changed", { mode: "grid" });
  kernel.emitBus("sheets:changed", { active: 0, sheets: [{ ...sheet, kind }] });
  kernel.emitBus("grid:resetup", { sheet: 0 });
  await settleTasks();
  return { at, windowEl, canvas, kernel };
}

it("a chart sheet lies in the middle of the window until it is larger than that", async () => {
  const { at, windowEl } = await shown("chart");
  expect(await at(0.5)).toEqual({ x: -700, y: -500, room: ["1000px", "700px"] });
  expect(await at(1.25)).toEqual({ x: -100, y: -80, room: ["1000px", "700px"] });
  // A gesture shows what the zoom after it will.
  expect(await at(1.5, true)).toEqual({ x: -50 / 1.5, y: -50 / 1.5, room: ["1000px", "700px"] });
  expect(await at(3)).toEqual({ x: 0, y: 0, room: ["1800px", "1200px"] });
  // At its lower right corner, and back.
  Object.assign(windowEl, { scrollLeft: 800, scrollTop: 500 });
  windowEl.dispatch("scroll");
  expect(await at(1.25)).toMatchObject({ x: -100, y: -80 });
});

it("a sheet of cells begins at the corner", async () => {
  const { at } = await shown("cells");
  expect(await at(0.5)).toEqual({ x: 0, y: 0, room: ["1500px", "1050px"] });
});

it("the pointer means the place of the chart that it is over", async () => {
  const { at, canvas, kernel } = await shown("chart");
  await at(0.5);
  canvas.dispatch("pointerdown", { button: 0, clientX: 360, clientY: 260, pointerId: 1, shiftKey: false });
  const begin = kernel.exec.mock.calls.find(([id]) => id === "selection.begin");
  expect(begin).toMatchObject(["selection.begin", { loc: { scrollX: -700, scrollY: -500 }, x: 720, y: 520 }]);
});
