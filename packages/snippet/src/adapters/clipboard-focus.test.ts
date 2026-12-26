/**
 * clipboard-focus.test.ts — whether a selection of cells takes the focus (node env). A click
 * gives it to the copy buffer. One who goes by the keyboard, as through the cards of the
 * comments panel, stays where they are. And whether ⌘C is for the cells at all.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Kernel } from "@parasma/headless";
import type { Viewer } from "@parasma/core";
import { countingElement, countingScope, fakeKernel, fakeViewer } from "./leak-harness";
import { DomClipboardAdapter } from "./dom-clipboard-adapter";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

/** Whether the copy buffer takes the focus from an element that has it from the keyboard or not. */
function takesFocusFrom(byKeyboard: boolean): boolean {
  const kernel = fakeKernel();
  const focus = vi.fn();
  const sink = Object.assign(countingElement(), { setAttribute() {}, focus });
  const scope = Object.assign(countingScope(), {
    activeElement: () => ({ matches: (selector: string) => selector === ":focus-visible" && byKeyboard }),
    getSelection: () => null,
  });
  Object.assign(scope.doc, { createElement: () => sink });
  const adapter = new DomClipboardAdapter({
    kernel: kernel as unknown as Kernel,
    scope,
    viewer: fakeViewer() as unknown as Viewer,
    root: countingElement() as unknown as HTMLElement,
    isInteractiveFocus: () => false,
  });
  kernel.emitBus("selection:changed", { kind: "cells", collapsed: true, sheet: 0, range: { r0: 1, c0: 1, r1: 1, c1: 1 }, seq: 1 });
  adapter.destroy();
  return focus.mock.calls.length > 0;
}

it("leaves the focus to one who goes by the keyboard", () => {
  expect(takesFocusFrom(false)).toBe(true);
  expect(takesFocusFrom(true)).toBe(false);
});

/** Whether ⌘C copies the selected cells while a text of the page is selected too. */
async function copiesCells(isTextSelected: boolean): Promise<boolean> {
  const kernel = fakeKernel();
  const scope = Object.assign(countingScope(), {
    activeElement: () => null,
    getSelection: () => ({ isCollapsed: !isTextSelected, anchorNode: {}, removeAllRanges() {}, addRange() {} }),
    createRange: () => ({ selectNodeContents() {} }),
  });
  const sink = Object.assign(countingElement(), { setAttribute() {}, focus() {}, contains: () => false });
  Object.assign(scope.doc, { createElement: () => sink });
  const adapter = new DomClipboardAdapter({
    kernel: kernel as unknown as Kernel,
    scope,
    viewer: fakeViewer() as unknown as Viewer,
    root: countingElement() as unknown as HTMLElement,
    isInteractiveFocus: () => false,
  });
  kernel.emitBus("selection:changed", { kind: "cells", collapsed: true, sheet: 0, range: { r0: 1, c0: 1, r1: 1, c1: 1 }, seq: 1 });
  scope.win.dispatch("keydown", { metaKey: true, key: "c" });
  await Promise.resolve();
  adapter.destroy();
  return kernel.exec.mock.calls.some(([id]) => String(id).startsWith("clipboard."));
}

it("leaves a selected text of the page to the browser", async () => {
  expect(await copiesCells(false)).toBe(true);
  expect(await copiesCells(true)).toBe(false);
});
