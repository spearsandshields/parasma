/**
 * zoom-cursor.test.ts — what is under the cursor when a zoom begins is under it when the
 * zoom ends (node env), on a page far down a document and in the grid of a sheet.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import {
  installGlobals,
  countingElement,
  countingScope,
  fakeKernel,
  fakeViewer,
  structuralElement,
  installDrivableObserver,
  primeViewportPages,
  settleTasks,
  type InstalledGlobals,
  type StructuralEl,
} from "./leak-harness";
import { DomViewportAdapter } from "./dom-viewport-adapter";
import { DomGridAdapter } from "./dom-grid-adapter";
import type { Kernel } from "@parasma/headless";
import type { Viewer } from "@parasma/core";

let g: InstalledGlobals;
beforeEach(() => {
  g = installGlobals();
});
afterEach(() => g.restore());

const GAP = 24;
const WINDOW = { width: 800, height: 700 };

/** Pages one below the other in a window that scrolls, laid out as the style sheet has it:
 *  a gap of a fixed height before each, and each in the middle while it fits. */
async function pagesOf(sizes: Array<{ widthPx: number; heightPx: number }>) {
  const scope = countingScope();
  (scope.doc as unknown as { createElement: (t: string) => StructuralEl }).createElement = (t) => structuralElement(t);
  installDrivableObserver();
  const kernel = fakeKernel();
  const [container, windowEl] = [structuralElement(), structuralElement()];
  const viewer = fakeViewer();
  viewer.pageSize = vi.fn(async (idx: number) => sizes[idx]);
  const adapter = new DomViewportAdapter({
    kernel: kernel as unknown as Kernel,
    scope,
    viewer: viewer as unknown as Viewer,
    pagesContainer: container as unknown as HTMLElement,
    viewerEl: windowEl as unknown as HTMLElement,
  });
  const pages = await primeViewportPages(kernel, g.raf, container, sizes.length);
  Object.assign(container, { querySelectorAll: () => pages });
  const scroll = { left: 0, top: 0 };
  const px = (page: StructuralEl, side: "width" | "height") => Number.parseFloat(String(page.style[side]));
  const rect = (i: number) => {
    const [width, height] = [px(pages[i], "width"), px(pages[i], "height")];
    const above = pages.slice(0, i).reduce((sum, page) => sum + px(page, "height") + GAP, GAP);
    return { left: Math.max(0, (WINDOW.width - width) / 2) - scroll.left, top: above - scroll.top, width, height };
  };
  pages.forEach((page, i) => Object.assign(page, { getBoundingClientRect: () => rect(i) }));
  const scrollTo = (to: { left: number; top: number }) => {
    const room = Math.max(0, ...pages.map((page) => px(page, "width") - WINDOW.width));
    Object.assign(scroll, { left: Math.min(to.left, room), top: to.top });
  };
  Object.assign(windowEl, { getBoundingClientRect: () => ({ left: 0, top: 0, ...WINDOW }), scrollTo });
  Object.defineProperties(windowEl, { scrollLeft: { get: () => scroll.left }, scrollTop: { get: () => scroll.top } });
  return { adapter, rect, scrollTo };
}

const PORTRAIT = { widthPx: 816, heightPx: 1056 };
const LANDSCAPE = { widthPx: 1056, heightPx: 816 };

describe("a zoom of pages", () => {
  it.each([
    ["the first page", 0, 500],
    ["the eleventh page, below ten gaps", 10, 300],
    ["a page of another size than the first", 5, 300],
  ])("keeps the place under the cursor: %s", async (_, page, into) => {
    const sizes = Array.from({ length: 12 }, (_, i) => (i >= 4 && i < 8 ? LANDSCAPE : PORTRAIT));
    const { adapter, rect, scrollTo } = await pagesOf(sizes);
    const cursor = { x: 560, y: 420 };
    scrollTo({ left: 0, top: rect(page).top + into - cursor.y });
    const before = rect(page);
    const [fx, fy] = [(cursor.x - before.left) / before.width, (cursor.y - before.top) / before.height];
    adapter.setZoomAnchor(cursor.x, cursor.y);
    for (const [scale, gesturing] of [[1.3, true], [1.7, true], [2, true], [2, false]] as const) {
      adapter.setScale(scale, gesturing);
      const now = rect(page);
      expect(now.left + fx * now.width).toBeCloseTo(cursor.x);
      expect(now.top + fy * now.height).toBeCloseTo(cursor.y);
    }
  });

  it("keeps the gap under the cursor, which does not grow", async () => {
    const { adapter, rect, scrollTo } = await pagesOf(Array.from({ length: 4 }, () => PORTRAIT));
    scrollTo({ left: 0, top: rect(2).top - 10 - 420 });
    adapter.setZoomAnchor(400, 420);
    adapter.setScale(3, false);
    expect(rect(2).top - 420).toBeCloseTo(10);
  });
});

describe("a zoom of the grid", () => {
  /** A window of 1000 by 700 px on a large sheet, scrolled to 300, 200. */
  async function grid() {
    const kernel = fakeKernel();
    const scope = countingScope();
    const [windowEl, canvas] = [countingElement(), countingElement()];
    Object.assign(windowEl, {
      clientWidth: 1000,
      clientHeight: 700,
      scrollTo: (scrollLeft: number, scrollTop: number) => void Object.assign(windowEl, { scrollLeft, scrollTop }),
    });
    Object.assign(canvas, { getContext: () => null, getBoundingClientRect: () => ({ left: 0, top: 0, width: 1000, height: 700 }) });
    kernel.exec.mockImplementation(async (id: string) => {
      if (id === "grid.extent") return { width: 9000, height: 9000 };
      if (id === "grid.scrollFor") return { x: 300, y: 200 };
      return undefined;
    });
    const adapter = new DomGridAdapter({
      kernel: kernel as unknown as Kernel,
      scope,
      viewer: fakeViewer() as unknown as Viewer,
      gridviewEl: windowEl as unknown as HTMLElement,
      gridCanvasEl: canvas as unknown as HTMLCanvasElement,
      gridSpacerEl: countingElement() as unknown as HTMLElement,
      viewerEl: countingElement() as unknown as HTMLElement,
    });
    kernel.emitBus("grid:mode-changed", { mode: "grid" });
    kernel.emitBus("grid:resetup", { sheet: 0 });
    await settleTasks();
    const zoom = (scale: number, gesturing: boolean) => {
      kernel.emitBus("zoom:changed", { scale, gesturing });
      return settleTasks();
    };
    const at = () => [windowEl, windowEl].map((el, i) => (el as unknown as Record<string, number>)[i ? "scrollTop" : "scrollLeft"]);
    return { adapter, scope, zoom, at };
  }

  it("keeps the cell under the cursor however long the zoom takes", async () => {
    const { adapter, scope, zoom, at } = await grid();
    adapter.setZoomAnchor(600, 400);
    // The cursor is held by the gesture: nothing that runs out can drop it.
    expect(scope.pendingTimers()).toBe(0);
    await zoom(1.5, true);
    await zoom(2, true);
    await zoom(2, false);
    expect(at()).toEqual([(300 + 600) * 2 - 600, (200 + 400) * 2 - 400]);
  });

  it("goes by a new cursor in the next zoom, and by none after it", async () => {
    const { adapter, zoom, at } = await grid();
    adapter.setZoomAnchor(600, 400);
    await zoom(2, true);
    await zoom(2, false);
    adapter.setZoomAnchor(0, 0);
    await zoom(4, true);
    await zoom(4, false);
    expect(at()).toEqual([2400, 1600]);
    // A zoom without a cursor restores the place that is remembered for the sheet.
    await zoom(1, false);
    expect(at()).toEqual([300, 200]);
  });
});
