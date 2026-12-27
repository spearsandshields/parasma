/**
 * Load-kind dispatch test.
 *
 * `Viewer.load(bytes)` must branch on the document format sniffed from the ZIP
 * package: an xlsx (whose central directory names `xl/workbook.xml`, or other
 * parts under `xl/`) routes to the WASM `loadXlsx` entry and reports
 * `documentKind: 'excel'`, a pptx likewise to `loadPptx`; everything else (docx,
 * or any non-ZIP blob) routes to `loadDocx` and reports `'word'`. The
 * `pageSize`/`pageReady` streaming contracts are identical across both kinds —
 * only the load entry and the reported kind differ.
 *
 * We inject a fake wasm-bindgen handle (same trick as load-serialization.test)
 * and record which load entry fired. The xlsx path requests the normal-style
 * font ("Calibri") through `#loadFontsFor`; we stub `fetch` to reject so those
 * font tasks fail fast (they are caught + warned, never thrown) and the load
 * resolves deterministically without hitting the network.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { strToU8, zipSync } from "fflate";
import { compoundFile } from "./compound-file-fixture";
import { UnsupportedFormatError, Viewer } from "./index";

/**
 * Fake wasm-bindgen Viewer recording which load entry was called. Models both
 * the docx (`loadDocx`/`setNow`) and xlsx (`loadXlsx`) entries plus the shared
 * streaming surface (`runLayout`/`pageSize`/`abortLayout`). Font/image hooks are
 * present so `#doLoad`/`#doLoadXlsx` run their full setup; they record nothing
 * load-bearing for this test.
 */
class FakeWasm {
  log: string[] = [];
  #resolveRun: ((total: number) => void) | null = null;

  loadDocx(_bytes: Uint8Array): void {
    this.log.push("loadDocx");
  }
  loadXlsx(_bytes: Uint8Array): void {
    this.log.push("loadXlsx");
  }
  loadPptx(_bytes: Uint8Array): void {
    this.log.push("loadPptx");
  }
  abortLayout(): void {
    this.log.push("abort");
    const r = this.#resolveRun;
    this.#resolveRun = null;
    r?.(0);
  }
  async runLayout(_cb: (idx: number) => void): Promise<number> {
    this.log.push("runLayout");
    return new Promise<number>((res) => {
      this.#resolveRun = res;
    });
  }
  setNow(_n: number): void {}
  pageSize(): { widthPx: number; heightPx: number } {
    return { widthPx: 800, heightPx: 600 };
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
}

function makeViewer(wasm: FakeWasm): Viewer {
  // Constructor is `private` at compile time only; inject the fake at runtime.
  return new (Viewer as unknown as { new (w: unknown): Viewer })(wasm);
}

/**
 * Build a tiny ZIP whose stored part names include `partName`, so the byte
 * substring sniff classifies it. Real OPC packages store the part name verbatim
 * (uncompressed) in the local-file header; a stored (method 0) entry reproduces
 * that for the sniffer without pulling in a zip lib.
 */
function makeZipNaming(partName: string): Uint8Array {
  const name = new TextEncoder().encode(partName);
  const header = new Uint8Array(30 + name.length);
  // Local file header signature "PK\x03\x04".
  header[0] = 0x50;
  header[1] = 0x4b;
  header[2] = 0x03;
  header[3] = 0x04;
  // Filename length at offset 26 (little-endian); 0 bytes of file data.
  header[26] = name.length & 0xff;
  header[27] = (name.length >> 8) & 0xff;
  header.set(name, 30);
  return header;
}

describe("load() document-kind dispatch", () => {
  const realFetch = globalThis.fetch;

  beforeEach(() => {
    // Font fetches in the xlsx path go through the network; reject fast so they
    // fail (caught + warned) instead of stalling the test.
    globalThis.fetch = vi.fn(() =>
      Promise.reject(new Error("network disabled in test")),
    ) as unknown as typeof fetch;
  });
  afterEach(() => {
    globalThis.fetch = realFetch;
    vi.restoreAllMocks();
  });

  it("routes an xlsx package to loadXlsx and reports documentKind 'excel'", async () => {
    const wasm = new FakeWasm();
    const viewer = makeViewer(wasm);

    const info = await viewer.load(makeZipNaming("xl/workbook.xml"));

    expect(info.documentKind).toBe("excel");
    expect(wasm.log).toContain("loadXlsx");
    expect(wasm.log).not.toContain("loadDocx");
    // Shared streaming contract preserved: pageSize flows through unchanged.
    expect(info.pageSize).toEqual({ widthPx: 800, heightPx: 600 });
  });

  it("routes a pptx package to loadPptx and reports documentKind 'ppt'", async () => {
    const wasm = new FakeWasm();
    const viewer = makeViewer(wasm);

    const info = await viewer.load(makeZipNaming("ppt/presentation.xml"));

    expect(info.documentKind).toBe("ppt");
    expect(wasm.log).toContain("loadPptx");
    expect(wasm.log).not.toContain("loadDocx");
    expect(wasm.log).not.toContain("loadXlsx");
    // Shared streaming contract preserved: pageSize flows through unchanged.
    expect(info.pageSize).toEqual({ widthPx: 800, heightPx: 600 });
  });

  it("routes a docx package to loadDocx and reports documentKind 'word'", async () => {
    const wasm = new FakeWasm();
    const viewer = makeViewer(wasm);

    const info = await viewer.load(makeZipNaming("word/document.xml"));

    expect(info.documentKind).toBe("word");
    expect(wasm.log).toContain("loadDocx");
    expect(wasm.log).not.toContain("loadXlsx");
    expect(info.pageSize).toEqual({ widthPx: 800, heightPx: 600 });
  });

  it("routes a docx with a chart's workbook stored inside it to loadDocx", async () => {
    const workbook = zipSync({ "xl/workbook.xml": strToU8("<workbook/>") }, { level: 0 });
    const wasm = new FakeWasm();

    const info = await makeViewer(wasm).load(zipSync({
      "word/embeddings/Microsoft_Excel_Sheet1.xlsx": workbook,
      "word/document.xml": strToU8("<w:document/>"),
    }, { level: 0 }));

    expect(info.documentKind).toBe("word");
    expect(wasm.log).toContain("loadDocx");
    expect(wasm.log).not.toContain("loadXlsx");
  });

  it.each([
    ["word", "word/trial.xml", "loadDocx"],
    ["excel", "xl/trial.xml", "loadXlsx"],
    ["ppt", "ppt/trial.xml", "loadPptx"],
    ["word", "other/trial.xml", "loadDocx"],
  ])("routes a package by its folder when its main part has another name: %s, %s", async (kind, main, entry) => {
    const wasm = new FakeWasm();

    const info = await makeViewer(wasm).load(zipSync({
      "[Content_Types].xml": strToU8("<Types/>"),
      [main]: strToU8("<main/>"),
    }));

    expect(info.documentKind).toBe(kind);
    expect(wasm.log.filter((call) => /^load(Docx|Xlsx|Pptx)$/.test(call))).toEqual([entry]);
  });

  it.each([
    ["password-protected", ["EncryptionInfo", "EncryptedPackage"], "is protected with a password, so it cannot be shown"],
    ["legacy-binary", ["WordDocument"], "is in the old binary format of Office (.doc, .xls, .ppt), which cannot be shown"],
  ])("refuses a file for what it is (%s), and opens the next one", async (reason, streams, says) => {
    const wasm = new FakeWasm();
    const viewer = makeViewer(wasm);

    const refused: unknown = await viewer.load(compoundFile(streams), "report").catch((e: unknown) => e);

    expect(refused).toBeInstanceOf(UnsupportedFormatError);
    expect(refused).toMatchObject({ name: "UnsupportedFormatError", reason, message: `report ${says}` });
    await expect(viewer.load(compoundFile(streams))).rejects.toThrow(`This file ${says}`);
    expect(wasm.log).toEqual([]);
    expect((await viewer.load(makeZipNaming("word/document.xml"))).documentKind).toBe("word");
  });

  it("treats a non-ZIP blob as docx (the parser has the last word)", async () => {
    const wasm = new FakeWasm();
    const viewer = makeViewer(wasm);

    const info = await viewer.load(new Uint8Array([1, 2, 3, 4, 5]));

    expect(info.documentKind).toBe("word");
    expect(wasm.log).toContain("loadDocx");
    expect(wasm.log).not.toContain("loadXlsx");
  });

  it.each([
    ["bytes in no format", Uint8Array.of(1, 2, 3)],
    ["a file with nothing in it", new Uint8Array()],
    ["a ZIP of other files", zipSync({ "photo.jpg": new Uint8Array() })],
    ["a document that broke off", makeZipNaming("word/document.xml").slice(0, 40)],
  ])("refuses what the parser cannot read either: %s", async (_, bytes) => {
    const wasm = new FakeWasm();
    wasm.loadDocx = () => {
      throw "Could not find EOCD";
    };
    const refused = { name: "UnsupportedFormatError", reason: "unrecognized", cause: "Could not find EOCD" };
    await expect(makeViewer(wasm).load(bytes, "a.bin")).rejects.toMatchObject({ ...refused, message: "a.bin is damaged, or in a format that cannot be shown" });
    await expect(makeViewer(wasm).load(bytes)).rejects.toMatchObject({ ...refused, message: "This file is damaged, or in a format that cannot be shown" });
    // What is wrong with a document is the parser's to say.
    await expect(makeViewer(wasm).load(makeZipNaming("word/document.xml"))).rejects.toBe("Could not find EOCD");
  });
});
