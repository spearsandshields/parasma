/**
 * scale-before-pages.test.ts — a zoom that is set while no page has a size yet (node env).
 *
 * That is so between two documents, and in a spreadsheet as long as only its grid was shown.
 * The pages that come then have to be laid out at that zoom: nothing sets it a second time.
 */
import { describe, it, expect, beforeEach, afterEach } from "vitest";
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
});
afterEach(() => g.restore());

function make() {
  const scope = countingScope();
  (scope.doc as unknown as { createElement: (t: string) => StructuralEl }).createElement = (t) =>
    structuralElement(t);
  installDrivableObserver();
  const kernel = fakeKernel();
  const pages = structuralElement();
  const adapter = new DomViewportAdapter({
    kernel: kernel as unknown as Kernel,
    scope,
    viewer: fakeViewer() as unknown as Viewer,
    pagesContainer: pages as unknown as HTMLElement,
    viewerEl: structuralElement() as unknown as HTMLElement,
  });
  const width = async () => {
    const [page] = await primeViewportPages(kernel, g.raf, pages, 1);
    return Number.parseFloat(String(page.style.width));
  };
  const clear = () => {
    adapter.clear();
    // The element of the harness keeps its children when its `innerHTML` is emptied.
    pages.children.length = 0;
  };
  return { adapter, width, clear };
}

describe("a zoom that is set before the pages are there", () => {
  it("is that of the first pages, and then that of the pages of the next document", async () => {
    const normal = await make().width();
    const { adapter, width, clear } = make();
    adapter.setScale(2, false);
    expect(await width()).toBeCloseTo(2 * normal);
    clear();
    adapter.setScale(1, false);
    expect(await width()).toBeCloseTo(normal);
  });
});
