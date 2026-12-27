/**
 * grid-scroll.test.ts — going to a cell of the grid (node env): on the sheet that shows,
 * and on one that is still being set up. And what a click on a link there does.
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
    if (id === "links.linkAt") return { kind: "url", href: "https://example.com" };
    return undefined;
  });
  const seen: unknown[] = [];
  const grid = new DomGridAdapter({
    onCellSelect: (cell) => seen.push(cell?.ref ?? null),
    onLink: (link) => seen.push(link),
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
  return { grid, kernel, canvas, seen, show, at: () => [windowEl.scrollLeft, windowEl.scrollTop] };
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

/** The commands on the selection and the sheets that `kernel` got, without their answers. */
const did = (kernel: Awaited<ReturnType<typeof opened>>["kernel"]) =>
  kernel.exec.mock.calls.filter(([id]) => /^(selection|sheets)\./.test(id as string));

const place = (index: number) => ({
  index,
  range: { r0: 200, c0: 6, r1: 201, c1: 7 },
  gridX: 400,
  gridY: 4000,
  cell: { ref: "F200", raw: "", display: "" },
});

it("selects the cells that a link leads to and shows them", async () => {
  const { grid, kernel, seen, at } = await opened();
  kernel.exec.mockClear();
  grid.goToPlace(place(0));
  expect(did(kernel)).toEqual([["selection.selectCells", { sheet: 0, range: place(0).range }]]);
  expect(at()).toEqual([30, 4000 - 700 / 4]);
  expect(seen.at(-1)).toBe("F200");
});

it("selects them on another sheet once that shows, after the old selection is gone", async () => {
  const { grid, kernel, seen, show, at } = await opened();
  kernel.exec.mockClear();
  grid.goToPlace(place(1));
  expect(did(kernel)).toEqual([["sheets.select", 1]]);
  show(1);
  await settleTasks();
  expect(did(kernel).slice(1)).toEqual([
    ["selection.clear"],
    ["selection.selectCells", { sheet: 1, range: place(1).range }],
  ]);
  expect(at()).toEqual([30, 4000 - 700 / 4]);
  expect(seen.at(-1)).toBe("F200");
  // The reader chose a third sheet before the second one showed: they stay there.
  grid.goToPlace(place(0));
  show(2);
  show(0);
  await settleTasks();
  expect(at()).toEqual([30, 40]);
});

it("drops the cell that was selected in the other view, and keeps it while the view stays", async () => {
  const { kernel, seen } = await opened();
  seen.length = 0;
  kernel.emitBus("grid:mode-changed", { mode: "grid" });
  expect(seen).toEqual([]);
  kernel.emitBus("grid:mode-changed", { mode: "pages" });
  expect(seen).toEqual([null]);
  kernel.emitBus("grid:mode-changed", { mode: "grid" });
  expect(seen).toEqual([null, null]);
});

it("follows the link under a click in the scrolled grid, and selects by a drag", async () => {
  const { kernel, canvas, seen } = await opened();
  const link = { kind: "url", href: "https://example.com" };
  const point = (x: number, more = {}) => ({ button: 0, pointerId: 1, clientX: x, clientY: 60, detail: 1, ...more });
  const press = async (from: number, to: number, more = {}) => {
    seen.length = 0;
    canvas.dispatch("pointerdown", point(from, more));
    canvas.dispatch("pointerup", point(to, more));
    canvas.dispatch("click", point(to, more));
    await settleTasks();
    return seen.filter((what) => what && typeof what === "object");
  };
  expect(await press(200, 201)).toEqual([link]);
  expect(kernel.exec).toHaveBeenCalledWith("selection.begin", expect.anything());
  expect(kernel.exec).toHaveBeenCalledWith("links.linkAt", {
    page: 0,
    x: 201,
    y: 60,
    scrollX: 30,
    scrollY: 40,
  });
  expect(await press(200, 260)).toEqual([]);
  expect(await press(200, 200, { shiftKey: true })).toEqual([]);
  kernel.emitBus("tool:mode-changed", { mode: "hand" });
  expect(await press(200, 200)).toEqual([]);
});
