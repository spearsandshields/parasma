/**
 * The keys that turn slides, and a chosen "fit width" or "fit page" in the pages of a workbook
 * whose sheets are printed on paper of different sizes (node env, the whole stage on stand-ins for the elements).
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { asDynamic, createKernel, zoomPlugin, type Kernel, type SheetInfo } from "@parasma/headless";
import type { DocumentInfo, Viewer } from "@parasma/core";
import {
  countingScope,
  fakeViewer,
  installGlobals,
  settleTasks,
  structuralElement,
  type InstalledGlobals,
  type StructuralEl,
} from "./adapters/leak-harness";
import { attachDom } from "./attach-dom";
import type { DomBinding } from "./types";

/** What `el()` and the toolbar icons ask of an element, on top of the structural one. */
function element(tag: string): StructuralEl {
  const node = structuralElement(tag);
  const { querySelector } = node;
  const pages = (): StructuralEl[] => node.children.filter((child) => child.className === "page");
  return Object.assign(node, {
    append: (...children: StructuralEl[]) => children.forEach((child) => node.appendChild(child)),
    setAttribute() {},
    removeAttribute() {},
    toggleAttribute() {},
    scrollTo() {},
    scrollBy() {},
    classList: { add() {}, remove() {}, toggle() {}, contains: () => false },
    querySelector: (sel: string) =>
      pages().find((page) => sel === `.page[data-page="${page.dataset.page}"]`) ?? querySelector(sel),
    querySelectorAll: pages,
  });
}

const LETTER = { widthPx: 816, heightPx: 1056 };
const A3_WIDE = { widthPx: 1587, heightPx: 1122 };
const sheet = (name: string, firstPage: number): SheetInfo =>
  ({ name, firstPage, pageCount: 1, maxRow: 9, kind: "cells", state: "visible", tabColor: null }) as SheetInfo;
const SHEETS = [sheet("Letter", 0), sheet("A3", 1)];

let g: InstalledGlobals;
let kernel: Kernel;
let dom: DomBinding;
let resized: () => void;
let keydown: (e: unknown) => void;
beforeEach(async () => {
  g = installGlobals();
  vi.stubGlobal("ResizeObserver", class {
    constructor(cb: () => void) {
      resized = cb;
    }
    observe() {}
    disconnect() {}
  });
  vi.stubGlobal("getComputedStyle", () => ({ paddingTop: "0px" }));
  const root = Object.assign(element("div"), {
    addEventListener: (type: string, cb: (e: unknown) => void) => void (type === "keydown" && (keydown = cb)),
  });
  const scope = countingScope({ root: root as unknown as HTMLElement });
  Object.assign(scope.doc, { createElement: element, createElementNS: (_: string, tag: string) => element(tag) });
  vi.stubGlobal("document", scope.doc);

  kernel = createKernel();
  kernel.use(zoomPlugin());
  await kernel.boot();
  // The other plugins have no part in this.
  const exec = (id: string, ...args: unknown[]) =>
    kernel.commands.has(id) ? kernel.exec(asDynamic(id), ...args) : Promise.resolve();
  const viewer = fakeViewer();
  viewer.pageSize = vi.fn(async (page: number) => (page === 0 ? LETTER : A3_WIDE));
  const stand = Object.assign(viewer, { onPanic: () => () => {}, on: () => () => {} });
  dom = attachDom(scope, { viewer: stand as unknown as Viewer, kernel: { ...kernel, exec } as Kernel });
  Object.assign(dom.viewerEl, { clientWidth: 1048 });
  Object.assign(dom.stage, { clientHeight: 748 });
  dom.setLoaded({ documentKind: "excel", pageSize: LETTER } as DocumentInfo, "a.xlsx");
  for (const pageIndex of [0, 1]) kernel.paint.requestPaint({ tag: "page", pageIndex });
  for (let i = 0; i < 3; i++) {
    g.raf.flush();
    await settleTasks();
  }
  view("pages");
  show(0);
});
afterEach(() => {
  dom.destroy();
  vi.unstubAllGlobals();
  g.restore();
});

const show = (active: number) => kernel.bus.emit("sheets:changed", { active, sheets: SHEETS });
const view = (mode: "grid" | "pages") => kernel.bus.emit("grid:mode-changed", { mode });
const fit = (mode: "width" | "page") => void kernel.exec("zoom.fit", { scale: dom.computeFit(mode), mode });

describe("the keys that turn slides", () => {
  const press = (key: string, more: object = {}) => {
    const e = { key, target: dom.viewerEl, preventDefault: vi.fn(), ...more };
    keydown(e);
    return e.preventDefault.mock.calls.length;
  };
  it("take the reader one on or back, and only in a presentation", () => {
    expect(press("ArrowRight")).toBe(0);
    dom.setLoaded({ documentKind: "ppt", pageSize: LETTER, pageCount: 3 } as DocumentInfo, "a.pptx");
    expect([press("ArrowRight"), press("PageUp"), press("a"), press("ArrowRight", { metaKey: true })]).toEqual([1, 1, 0, 0]);
    expect(press("PageDown", { target: element("input") })).toBe(0);
  });
});

describe("the zoom that a page opens with", () => {
  const resizeTo = (width: number) => {
    Object.assign(dom.viewerEl, { clientWidth: width });
    resized();
    g.raf.flush();
    return dom.getScale();
  };
  it("follows the window until the reader chooses one", () => {
    dom.openAtWidth();
    expect(dom.getScale()).toBe(1);
    expect(resizeTo(648)).toBeCloseTo(600 / 816);
    expect(resizeTo(1448)).toBe(1);
    void kernel.exec("zoom.set", 1.25);
    expect(resizeTo(648)).toBe(1.25);
  });
});

describe("a fit chosen for the pages of one sheet", () => {
  it("is worked out again for the paper of the next one, both ways", () => {
    fit("width");
    expect(dom.getScale()).toBeCloseTo(1000 / 816);
    show(1);
    expect(dom.getScale()).toBeCloseTo(1000 / 1587);
    fit("page");
    expect(dom.getScale()).toBeCloseTo(700 / 1122);
    show(0);
    expect(dom.getScale()).toBeCloseTo(700 / 1056);
  });

  it("is no more once the reader sets a zoom", () => {
    fit("width");
    void kernel.exec("zoom.set", dom.getScale());
    show(1);
    expect(dom.getScale()).toBeCloseTo(1000 / 816);
  });

  it("does not touch the zoom of the grid, and is there again with the pages", () => {
    fit("width");
    view("grid");
    // The pages are hidden then, and have no room.
    Object.assign(dom.viewerEl, { clientWidth: 0 });
    resized();
    g.raf.flush();
    show(1);
    expect(dom.getScale()).toBeCloseTo(1000 / 816);
    Object.assign(dom.viewerEl, { clientWidth: 1048 });
    view("pages");
    expect(dom.getScale()).toBeCloseTo(1000 / 1587);
  });
});
