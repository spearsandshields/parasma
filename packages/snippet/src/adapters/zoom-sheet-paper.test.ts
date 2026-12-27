/**
 * zoom-sheet-paper.test.ts — a zoom of the pages of a sheet whose paper is not that of the
 * first one (node env). The pages of the other sheets are there, and do not show.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import {
  installGlobals,
  countingScope,
  fakeKernel,
  fakeViewer,
  structuralElement,
  installDrivableObserver,
  primeViewportPages,
  type InstalledGlobals,
  type StructuralEl,
} from "./leak-harness";
import { DomViewportAdapter } from "./dom-viewport-adapter";
import type { Kernel } from "@parasma/headless";
import type { Viewer } from "@parasma/core";

let g: InstalledGlobals;
beforeEach(() => {
  g = installGlobals();
  vi.stubGlobal("getComputedStyle", () => ({ paddingTop: "0px" }));
});
afterEach(() => {
  vi.unstubAllGlobals();
  g.restore();
});

describe("a zoom of a sheet on wider paper than the first one", () => {
  it("goes by the paper of the pages that show", async () => {
    const scope = countingScope();
    (scope.doc as unknown as { createElement: (t: string) => StructuralEl }).createElement = (t) => structuralElement(t);
    installDrivableObserver();
    const kernel = fakeKernel();
    const container = structuralElement();
    const viewerEl = structuralElement();
    const scrolled: number[] = [];
    Object.assign(viewerEl, { scrollTo: (to: { left: number }) => scrolled.push(to.left) });
    const viewer = fakeViewer();
    viewer.pageSize = vi.fn(async (idx: number) => ({ widthPx: idx === 0 ? 816 : 1632, heightPx: 1056 }));
    const adapter = new DomViewportAdapter({
      kernel: kernel as unknown as Kernel,
      scope,
      viewer: viewer as unknown as Viewer,
      pagesContainer: container as unknown as HTMLElement,
      viewerEl: viewerEl as unknown as HTMLElement,
    });
    const pages = await primeViewportPages(kernel, g.raf, container, 2);
    Object.assign(container, { querySelectorAll: () => pages });
    pages[0].style.display = "none";
    Object.assign(pages[1], { getBoundingClientRect: () => ({ left: -700, top: 0, width: 1632, height: 1056 }) });
    adapter.setScale(2, false);
    expect(pages.map((page) => Number.parseFloat(String(page.style.width)))).toEqual([1632, 3264]);
    // What was in the middle of the window, 408 pixels from its edge, is there still.
    expect(scrolled).toEqual([(700 + 408) * 2 - 408]);
    expect(adapter.sizeOf(1)).toEqual({ widthPx: 1632, heightPx: 1056 });
  });
});
