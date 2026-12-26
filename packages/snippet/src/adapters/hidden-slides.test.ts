/** hidden-slides.test.ts — what tells a reader that a slide is hidden (node env). */
import { afterEach, beforeEach, expect, it } from "vitest";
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

it("labels the hidden slides, before and after there are pages, and none of the next deck", async () => {
  const scope = countingScope();
  Object.assign(scope.doc, { createElement: (t: string) => structuralElement(t) });
  installDrivableObserver();
  const [kernel, container] = [fakeKernel(), structuralElement()];
  const adapter = new DomViewportAdapter({
    kernel: kernel as unknown as Kernel,
    scope,
    viewer: fakeViewer() as unknown as Viewer,
    pagesContainer: container as unknown as HTMLElement,
    viewerEl: structuralElement() as unknown as HTMLElement,
  });
  const labels = async () => {
    const pages: StructuralEl[] = await primeViewportPages(kernel, g.raf, container, 3);
    return pages.map((page) => [page.children[0].textContent, page.dataset.hidden !== undefined]);
  };
  const clear = () => {
    adapter.clear();
    // The element of the harness keeps its children when its `innerHTML` is emptied.
    container.children.length = 0;
  };
  const first = [["1", false], ["2 · Hidden", true], ["3", false]];

  adapter.setHiddenPages([1]);
  expect(await labels()).toEqual(first);
  clear();
  expect(await labels()).toEqual([["1", false], ["2", false], ["3", false]]);
  adapter.setHiddenPages([1]);
  expect(await labels()).toEqual(first);
});
