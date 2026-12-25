/**
 * plugin-sheets tests.
 *
 * plugin-sheets owns the Excel SHEET MODEL (sheets[] from viewer.sheetInfo()) +
 * the active sheet index + the switching DECISION, and emits a `sheets:changed`
 * bus event ({active, sheets}). It is a `@xstate/store` slice (NOT a machine),
 * deps:["loader","viewport"], and builds the strip on the bridged loadComplete
 * (the post-layout seam) from viewer.sheetInfo() — which is [] for non-spreadsheet
 * docs, so no documentKind gate is needed.
 *
 * We boot it alongside the REAL loaderPlugin + viewportPlugin against the same
 * FakeWasm/Viewer injection trick the loader/viewport tests use. To exercise the
 * excel path, load()'s sniff must classify the bytes as XLSX — the bytes carry
 * the ZIP magic + the "xl/workbook.xml" part-name needle so core routes to
 * #doLoadXlsx (which calls FakeWasm.loadXlsx → sheetInfo() returns the sheets);
 * a plain (non-xlsx) blob routes to the docx path (loadDocx → sheetInfo() []).
 */
import { describe, it, expect } from "vitest";
import { Viewer } from "@parasma/core";
import { createKernel } from "..";
import { loaderPlugin } from "./loader";
import { viewportPlugin } from "./viewport";
import { sheetsPlugin, sheetTabs, type SheetInfo } from "./sheets";

type SheetsChanged = { active: number; sheets: SheetInfo[] };

/**
 * FakeWasm mirroring the viewport-test fake, plus the SML surface plugin-sheets
 * reads: loadXlsx + sheetInfo. runLayout streams a configurable page burst.
 */
class FakeWasm {
  // Mirrors core's contract: sheetInfo() is [] unless a spreadsheet is loaded.
  private isXlsx = false;
  constructor(
    private readonly pages: number,
    private readonly sheets: SheetInfo[] = [],
    private readonly opensOn = 0,
  ) {}
  loadDocx(_bytes: Uint8Array): void {
    this.isXlsx = false;
  }
  loadXlsx(_bytes: Uint8Array): void {
    this.isXlsx = true;
  }
  loadPptx(_bytes: Uint8Array): void {
    this.isXlsx = false;
  }
  abortLayout(): void {}
  private held: Promise<void> | null = null;
  releaseLayout: () => void = () => {};
  /** Lay out nothing until `releaseLayout`. */
  holdLayout(): void {
    this.held = new Promise((resolve) => (this.releaseLayout = resolve));
  }
  async runLayout(cb: (idx: number) => void): Promise<number> {
    if (this.held) await this.held;
    for (let i = 0; i < this.pages; i++) cb(i);
    return this.pages;
  }
  setNow(_n: number): void {}
  pageSize(): { widthPx: number; heightPx: number } {
    return { widthPx: 612, heightPx: 792 };
  }
  fontFamiliesUsed(): string[] {
    return [];
  }
  addFontAlias(_doc: string, _sub: string): void {}
  loadFont(_f: string, _b: Uint8Array, _w: number, _i: boolean): void {}
  imageRefs(): unknown[] {
    return [];
  }
  clearImageBytes(): void {}
  sheetInfo(): SheetInfo[] {
    return this.isXlsx ? this.sheets : [];
  }
  activeSheet(): number {
    return this.isXlsx ? this.opensOn : 0;
  }
}

function makeViewer(wasm: FakeWasm): Viewer {
  return new (Viewer as unknown as { new (w: unknown): Viewer })(wasm);
}

/** Bytes that core's sniff classifies as XLSX: ZIP magic + "xl/workbook.xml". */
function xlsxBytes(): Uint8Array {
  const head = [0x50, 0x4b, 0x03, 0x04]; // "PK\x03\x04"
  const needle = [...new TextEncoder().encode("xl/workbook.xml")];
  return new Uint8Array([...head, ...needle]);
}

/** A plain (non-xlsx) blob → core routes to the docx path (documentKind 'word'). */
function docxBytes(): Uint8Array {
  return new Uint8Array([1, 2, 3, 4]);
}

async function bootKernel(pages: number, sheets: SheetInfo[] = [], opensOn = 0) {
  const wasm = new FakeWasm(pages, sheets, opensOn);
  const viewer = makeViewer(wasm);
  const kernel = createKernel();
  kernel.use(loaderPlugin(viewer));
  kernel.use(viewportPlugin(viewer));
  kernel.use(sheetsPlugin(viewer));
  await kernel.boot();
  return { kernel, viewer, wasm };
}

const settled = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

const VISIBLE = { kind: "cells", maxRow: 0, state: "visible", tabColor: null } as const;
const SHEETS: SheetInfo[] = [
  { name: "Sheet1", firstPage: 0, pageCount: 2, ...VISIBLE },
  { name: "Sheet2", firstPage: 2, pageCount: 1, ...VISIBLE },
  { name: "Sheet3", firstPage: 3, pageCount: 3, ...VISIBLE },
];

describe("plugin-sheets", () => {
  it("builds the sheet model from viewer.sheetInfo() on loadComplete (excel)", async () => {
    const { kernel } = await bootKernel(6, SHEETS);
    await kernel.exec("loader.open", xlsxBytes());

    const list = (await kernel.exec("sheets.list")) as SheetInfo[];
    expect(list).toEqual(SHEETS);
  });

  it("sheets.active defaults to 0", async () => {
    const { kernel } = await bootKernel(6, SHEETS);
    await kernel.exec("loader.open", xlsxBytes());
    expect(await kernel.exec("sheets.active")).toBe(0);
  });

  it("sheets.select updates active and emits 'sheets:changed' with {active,sheets}", async () => {
    const { kernel } = await bootKernel(6, SHEETS);
    await kernel.exec("loader.open", xlsxBytes());

    const events: SheetsChanged[] = [];
    kernel.bus.subscribe("sheets:changed", (e) => events.push(e));
    // Subscribing replays the latest (the build event) first.
    expect(events.at(-1)?.active).toBe(0);

    await kernel.exec("sheets.select", 2);
    expect(await kernel.exec("sheets.active")).toBe(2);
    const last = events.at(-1)!;
    expect(last.active).toBe(2);
    expect(last.sheets).toEqual(SHEETS);
  });

  it("sheets.select clamps out-of-range indices", async () => {
    const { kernel } = await bootKernel(6, SHEETS);
    await kernel.exec("loader.open", xlsxBytes());

    await kernel.exec("sheets.select", 99);
    expect(await kernel.exec("sheets.active")).toBe(SHEETS.length - 1);

    await kernel.exec("sheets.select", -5);
    expect(await kernel.exec("sheets.active")).toBe(0);
  });

  it("opens on the sheet the workbook was saved on, before the sheets are known", async () => {
    const { kernel, wasm } = await bootKernel(6, SHEETS, 1);
    const events: SheetsChanged[] = [];
    kernel.bus.subscribe("sheets:changed", (e) => events.push(e));
    wasm.holdLayout();
    await kernel.exec("loader.open", xlsxBytes());
    expect(events.at(-1)).toEqual({ active: 1, sheets: [] });
    events.length = 0;
    wasm.releaseLayout();
    await settled();
    expect(events).toEqual([{ active: 1, sheets: SHEETS }]);
  });

  it("opens on that sheet too when the layout is complete before the load says so", async () => {
    const { kernel } = await bootKernel(6, SHEETS, 1);
    await kernel.exec("loader.open", xlsxBytes());
    await settled();
    expect(await kernel.exec("sheets.active")).toBe(1);
  });

  it("an app that asks for a sheet gets it, before the layout is complete too", async () => {
    const { kernel, wasm } = await bootKernel(6, SHEETS, 1);
    wasm.holdLayout();
    await kernel.exec("loader.open", xlsxBytes());
    expect(await kernel.exec("sheets.list")).toEqual([]);
    await kernel.exec("sheets.select", 2);
    wasm.releaseLayout();
    await settled();
    expect((await kernel.exec("sheets.list")).length).toBe(3);
    expect(await kernel.exec("sheets.active")).toBe(2);
  });

  it("a sheet asked for too early is the last one when there are fewer", async () => {
    const { kernel, wasm } = await bootKernel(6, SHEETS, 1);
    wasm.holdLayout();
    await kernel.exec("loader.open", xlsxBytes());
    await kernel.exec("sheets.select", 40);
    wasm.releaseLayout();
    await settled();
    expect(await kernel.exec("sheets.active")).toBe(2);
  });

  it("stays on its sheet when the same workbook is laid out again", async () => {
    const { kernel } = await bootKernel(6, SHEETS, 1);
    await kernel.exec("loader.open", xlsxBytes());
    await kernel.exec("sheets.select", 2);
    // What a refresh of the fonts ends with.
    kernel.bus.emit("loadComplete", 6);
    await settled();
    expect(await kernel.exec("sheets.active")).toBe(2);
  });

  it("the next workbook opens on its own sheet, whatever was chosen before", async () => {
    const { kernel } = await bootKernel(6, SHEETS, 1);
    await kernel.exec("loader.open", xlsxBytes());
    await kernel.exec("sheets.select", 2);
    await kernel.exec("loader.open", xlsxBytes());
    await settled();
    expect(await kernel.exec("sheets.active")).toBe(1);
  });

  it("a hidden sheet has no tab, but for the one that is shown", () => {
    const states = ["hidden", "visible", "veryHidden", "visible"].map((state) => ({ state }) as SheetInfo);
    expect(sheetTabs(states, 1)).toEqual([1, 3]);
    expect(sheetTabs(states, 2)).toEqual([1, 2, 3]);
    expect(sheetTabs(states.filter((s) => s.state !== "visible"), 1)).toEqual([1]);
    expect(sheetTabs([], 0)).toEqual([]);
  });

  it("a hidden sheet can be selected, and leaves the numbers of the others alone", async () => {
    const sheets = SHEETS.map((s, i) => (i === 0 ? { ...s, state: "hidden" as const } : s));
    const { kernel } = await bootKernel(6, sheets, 1);
    await kernel.exec("loader.open", xlsxBytes());
    await settled();
    expect((await kernel.exec("sheets.list")).map((s) => s.state)).toEqual(["hidden", "visible", "visible"]);
    await kernel.exec("sheets.select", 0);
    expect(await kernel.exec("sheets.active")).toBe(0);
  });

  it("no strip for a word document (sheetInfo gated on excel kind)", async () => {
    const { kernel } = await bootKernel(3, SHEETS);
    await kernel.exec("loader.open", docxBytes());

    const list = (await kernel.exec("sheets.list")) as SheetInfo[];
    expect(list).toEqual([]);
  });

  it("resets the slice on a doc-switch loader status (loading)", async () => {
    const { kernel, viewer } = await bootKernel(6, SHEETS);
    await kernel.exec("loader.open", xlsxBytes());
    await kernel.exec("sheets.select", 1);
    expect((await kernel.exec("sheets.list") as SheetInfo[]).length).toBe(3);

    const events: SheetsChanged[] = [];
    kernel.bus.subscribe("sheets:changed", (e) => events.push(e));

    // A new load drives loader → loading (status-changed) → plugin-sheets resets.
    // We don't await here so we observe the reset emitted on the status edge.
    const p = kernel.exec("loader.open", docxBytes());
    expect((await kernel.exec("sheets.list") as SheetInfo[]).length).toBe(0);
    expect((await kernel.exec("sheets.active"))).toBe(0);
    // The reset emitted an empty set.
    expect(events.some((e) => e.sheets.length === 0)).toBe(true);
    await p;
    void viewer;
  });

  it("depends on loader + viewport (boots after both)", async () => {
    const wasm = new FakeWasm(1);
    const viewer = makeViewer(wasm);
    const kernel = createKernel();
    kernel.use(loaderPlugin(viewer));
    kernel.use(sheetsPlugin(viewer)); // missing viewport
    await expect(kernel.boot()).rejects.toThrow(/unknown plugin: viewport/);
  });
});
