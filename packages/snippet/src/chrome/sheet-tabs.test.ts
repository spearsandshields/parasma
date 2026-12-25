/**
 * Sheet tabs — workspace-fusion behavior: the tab row auto-HIDES for a
 * single-sheet workbook (a lone "CSV" tab adds nothing to the workspace);
 * multi-sheet shows the row with the active tab selected. There is NO view-mode
 * control — the grid IS the spreadsheet in the default chrome. Node-env test
 * with the toolbar.test.ts fake-DOM + fake-kernel pattern.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { Kernel } from "@parasma/headless";
import { createSheetTabs } from "./sheet-tabs";

class FakeEl {
  tag: string;
  children: FakeEl[] = [];
  attrs = new Map<string, string>();
  listeners = new Map<string, Set<(e: unknown) => void>>();
  style: Record<string, string> = {};
  textContent = "";
  title = "";
  className = "";
  constructor(tag: string) {
    this.tag = tag;
  }
  setAttribute(k: string, v: string): void {
    if (k === "class") this.className = v;
    this.attrs.set(k, v);
  }
  removeAttribute(k: string): void {
    this.attrs.delete(k);
  }
  getAttribute(k: string): string | null {
    return this.attrs.get(k) ?? null;
  }
  append(...nodes: (FakeEl | string)[]): void {
    for (const n of nodes) if (n instanceof FakeEl) this.children.push(n);
  }
  addEventListener(t: string, cb: (e: unknown) => void): void {
    const set = this.listeners.get(t) ?? new Set();
    set.add(cb);
    this.listeners.set(t, set);
  }
  set innerHTML(v: string) {
    if (v === "") this.children = [];
  }
  /** Where the row or the tab is, as a test sets it. */
  left = 0;
  width = 0;
  scrollLeft = 0;
  getBoundingClientRect(): { left: number; right: number } {
    return { left: this.left, right: this.left + this.width };
  }
  querySelectorAll(sel: string): FakeEl[] {
    const cls = sel.replace(/^\./, "");
    return this.children.filter((c) => c.className.split(" ").includes(cls));
  }
}

beforeEach(() => {
  (globalThis as { document?: unknown }).document = {
    createElement: (tag: string) => new FakeEl(tag),
    createTextNode: (t: string) => {
      const n = new FakeEl("#text");
      n.textContent = t;
      return n;
    },
  };
});
afterEach(() => {
  delete (globalThis as { document?: unknown }).document;
});

type BusCb = (payload: unknown) => void;

function fakeKernel(): { kernel: Kernel; emit: (id: string, payload: unknown) => void } {
  const subs = new Map<string, Set<BusCb>>();
  const kernel = {
    exec: vi.fn(() => Promise.resolve()),
    bus: {
      subscribe: (id: string, cb: BusCb) => {
        const set = subs.get(id) ?? new Set();
        set.add(cb);
        subs.set(id, set);
        return () => set.delete(cb);
      },
    },
  } as unknown as Kernel;
  return {
    kernel,
    emit: (id, payload) => {
      for (const cb of subs.get(id) ?? []) cb(payload);
    },
  };
}

const sheet = (name: string, more: object = {}) => ({
  name,
  kind: "cells",
  firstPage: 0,
  pageCount: 1,
  maxRow: 10,
  state: "visible",
  tabColor: null,
  ...more,
});

describe("sheet tabs — single-sheet auto-hide (workspace fusion)", () => {
  it("a MULTI-sheet workbook shows the tab row", () => {
    const { kernel, emit } = fakeKernel();
    const h = createSheetTabs({ kernel, onSheetChange: vi.fn() });
    const root = h.root as unknown as FakeEl;
    emit("sheets:changed", { active: 1, sheets: [sheet("Q1"), sheet("Q2")] });
    expect(root.getAttribute("data-show")).toBe("1");
    const tabs = root.querySelectorAll(".ps-tab");
    expect(tabs.length).toBe(2);
    expect(tabs[1]!.getAttribute("aria-selected")).toBe("true");
    h.destroy();
  });

  it("a SINGLE-sheet workbook hides the tab row", () => {
    const { kernel, emit } = fakeKernel();
    const h = createSheetTabs({ kernel, onSheetChange: vi.fn() });
    const root = h.root as unknown as FakeEl;
    emit("sheets:changed", { active: 0, sheets: [sheet("CSV")] });
    expect(root.getAttribute("data-show")).toBeNull();
    h.destroy();
  });

  it("multi → single (doc switch) re-hides the row", () => {
    const { kernel, emit } = fakeKernel();
    const h = createSheetTabs({ kernel, onSheetChange: vi.fn() });
    const root = h.root as unknown as FakeEl;
    emit("sheets:changed", { active: 0, sheets: [sheet("A"), sheet("B")] });
    expect(root.getAttribute("data-show")).toBe("1");
    emit("sheets:changed", { active: 0, sheets: [sheet("CSV")] });
    expect(root.getAttribute("data-show")).toBeNull();
    h.destroy();
  });
});

describe("sheet tabs — which sheets have one", () => {
  const LISTS = sheet("Lists", { state: "hidden" });
  const CODE = sheet("Code", { state: "veryHidden" });

  /** The strip, its tabs as `*A` for the active one, and the calls of a click. */
  function strip() {
    const { kernel, emit } = fakeKernel();
    const onSheetChange = vi.fn();
    const h = createSheetTabs({ kernel, onSheetChange });
    const root = h.root as unknown as FakeEl;
    const tabs = (): FakeEl[] => root.querySelectorAll(".ps-tab");
    const title = (t: FakeEl) => t.getAttribute("title")!.split(" ")[0];
    const names = () => tabs().map((t) => (t.getAttribute("aria-selected") === "true" ? "*" : "") + title(t));
    return { kernel, emit, onSheetChange, root, tabs, names };
  }

  it("leaves the hidden ones out, and selects by the place among all", () => {
    const { kernel, emit, onSheetChange, root, tabs, names } = strip();
    emit("sheets:changed", { active: 1, sheets: [LISTS, sheet("A"), CODE, sheet("B")] });
    expect(root.getAttribute("data-show")).toBe("1");
    expect(names()).toEqual(["*A", "B"]);
    for (const cb of tabs()[1]!.listeners.get("click")!) cb({});
    expect(kernel.exec).toHaveBeenCalledWith("sheets.select", 3);
    expect(onSheetChange).toHaveBeenCalledWith(3);
  });

  it("a hidden sheet has a tab while it is shown, and none after that", () => {
    const { emit, names } = strip();
    const sheets = [LISTS, sheet("A"), CODE, sheet("B")];
    emit("sheets:changed", { active: 2, sheets });
    expect(names()).toEqual(["A", "*Code", "B"]);
    emit("sheets:changed", { active: 0, sheets });
    expect(names()).toEqual(["*Lists", "A", "B"]);
    emit("sheets:changed", { active: 3, sheets });
    expect(names()).toEqual(["A", "*B"]);
  });

  it("one tab beside hidden sheets needs no row, until a hidden one is shown", () => {
    const { emit, root, names } = strip();
    const sheets = [sheet("A"), LISTS];
    emit("sheets:changed", { active: 0, sheets });
    expect(root.getAttribute("data-show")).toBeNull();
    emit("sheets:changed", { active: 1, sheets });
    expect(root.getAttribute("data-show")).toBe("1");
    expect(names()).toEqual(["A", "*Lists"]);
  });

  it("a tab has the colour of its sheet along its foot", () => {
    const { emit, tabs } = strip();
    emit("sheets:changed", { active: 0, sheets: [sheet("A", { tabColor: "#FF0000" }), sheet("B")] });
    expect(tabs().map((t) => t.style.boxShadow)).toEqual(["inset 0 -3px #FF0000", undefined]);
  });

  it("the row scrolls to the active tab, and no further than it must", () => {
    const { emit, root, tabs } = strip();
    const sheets = [sheet("A"), sheet("B"), sheet("C")];
    emit("sheets:changed", { active: 0, sheets });
    [root.left, root.width] = [100, 200];
    for (const [i, tab] of tabs().entries()) [tab.left, tab.width] = [100 + 90 * i, 90];
    emit("sheets:changed", { active: 1, sheets });
    expect(root.scrollLeft).toBe(0);
    emit("sheets:changed", { active: 2, sheets });
    expect(root.scrollLeft).toBe(70);
    for (const tab of tabs()) tab.left -= 70;
    emit("sheets:changed", { active: 0, sheets });
    expect(root.scrollLeft).toBe(0);
  });
});
