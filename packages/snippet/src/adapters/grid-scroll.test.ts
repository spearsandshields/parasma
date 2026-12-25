/**
 * grid-scroll.test.ts — going to a cell of the grid (node env): on the sheet that shows,
 * and on one that is still being set up.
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

/** A window of 1000 by 700 px on a workbook whose sheets were left at 30, 40. */
async function opened() {
  const kernel = fakeKernel();
  const [windowEl, canvas] = [countingElement(), countingElement()];
  Object.assign(windowEl, {
    clientWidth: 1000,
    clientHeight: 700,
    scrollTo(to: number | ScrollToOptions, top?: number) {
      const [x, y] = typeof to === "number" ? [to, top] : [to.left, to.top];
      Object.assign(windowEl, { scrollLeft: x, scrollTop: y });
    },
  });
  Object.assign(canvas, { getContext: () => null });
  kernel.exec.mockImplementation(async (id: string) => {
    if (id === "grid.extent") return { width: 5000, height: 9000 };
    if (id === "grid.scrollFor") return { x: 30, y: 40 };
    return undefined;
  });
  const grid = new DomGridAdapter({
    kernel: kernel as unknown as Kernel,
    scope: countingScope(),
    viewer: fakeViewer() as unknown as Viewer,
    gridviewEl: windowEl as unknown as HTMLElement,
    gridCanvasEl: canvas as unknown as HTMLCanvasElement,
    gridSpacerEl: countingElement() as unknown as HTMLElement,
    viewerEl: countingElement() as unknown as HTMLElement,
  });
  kernel.emitBus("grid:mode-changed", { mode: "grid" });
  const show = (sheet: number) => kernel.emitBus("grid:resetup", { sheet });
  show(0);
  await settleTasks();
  return { grid, show, at: () => [windowEl.scrollLeft, windowEl.scrollTop] };
}

it("goes to a cell of the sheet that shows, and stays when it is in view", async () => {
  const { grid, at } = await opened();
  expect(at()).toEqual([30, 40]);
  grid.scrollToContent(400, 300);
  expect(at()).toEqual([30, 40]);
  grid.scrollToContent(400, 4000);
  expect(at()).toEqual([30, 4000 - 700 / 4]);
});

it("goes to a cell of another sheet once that is set up, whatever its remembered place", async () => {
  const { grid, show, at } = await opened();
  show(1);
  grid.scrollToContent(400, 4000);
  // A second setup on the way (the window changed its size) does not undo it.
  show(1);
  await settleTasks();
  expect(at()).toEqual([30, 4000 - 700 / 4]);
  // Another sheet chosen before the first was ready: nothing goes there.
  show(0);
  grid.scrollToContent(400, 6000);
  show(1);
  await settleTasks();
  expect(at()).toEqual([30, 40]);
});
