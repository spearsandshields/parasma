/**
 * The EngineFacade two-tier conformance + capability + fallback
 * suite (the in-process/worker duality collapse). Complements
 * worker-remote.test.ts (which validates the RPC branch of the Viewer wrappers)
 * by testing the FACADE itself: that InProcessEngine and RemoteEngine satisfy the
 * SAME tier-1 interface with equivalent results, that capabilities are detected
 * correctly, that the tier-2 fallbacks compose (renderPage→replay, chart→false),
 * and that a genuinely-unservable method throws the LOUD EngineUnsupportedError.
 *
 * Each test states its RED condition (what a bad collapse trips).
 */
import { describe, it, expect, vi } from "vitest";
import { Viewer, type Transport, type TransportEvent } from "./index";
import { InProcessEngine, RemoteEngine } from "./engine";

// ── A wasm-export stand-in exposing the tier-1 methods the facade collapses ──
class FakeWasm {
  readonly calls: string[] = [];
  #rec(m: string) {
    this.calls.push(m);
  }
  // loads / layout / time
  loadDocx(_b: Uint8Array): void {
    this.#rec("loadDocx");
  }
  loadXlsx(_b: Uint8Array): void {
    this.#rec("loadXlsx");
  }
  loadPptx(_b: Uint8Array): void {
    this.#rec("loadPptx");
  }
  setNow(_n: number): void {
    this.#rec("setNow");
  }
  pageSize(): { widthPx: number; heightPx: number } {
    return { widthPx: 612, heightPx: 792 };
  }
  abortLayout(): void {
    this.#rec("abortLayout");
  }
  // wasm-bindgen returns undefined for Option::None; the facade must
  // normalize to null in BOTH arms (in-process reads it directly, remote via
  // #tryReq's ?? fallback).
  layoutTruncatedAt(): number | undefined {
    this.#rec("layoutTruncatedAt");
    return undefined;
  }
  runLayout(cb: (idx: number) => void): Promise<number> {
    cb(0);
    return Promise.resolve(1);
  }
  renderPageDisplayList(_idx: number): { opcodes: Float64Array; strings: string[] } {
    this.#rec("renderPageDisplayList");
    return { opcodes: new Float64Array(0), strings: [] };
  }
  recordGridViewport(): { opcodes: Float64Array; strings: string[] } {
    this.#rec("recordGridViewport");
    return { opcodes: new Float64Array(0), strings: [] };
  }
  // latent reads (the ones the worker path used to read empty locally)
  linkRects(idx: number): Array<{ x: number; y: number; w: number; h: number; target: string }> {
    this.#rec("linkRects");
    return [{ x: idx, y: 0, w: 10, h: 10, target: "url:https://x" }];
  }
  bookmarkPosition(name: string): { page: number; y: number } | null {
    this.#rec("bookmarkPosition");
    return name === "top" ? { page: 0, y: 0 } : null;
  }
  comments(): Array<unknown> {
    this.#rec("comments");
    return [{ id: 1, author: "A", date: null, initials: null, text: "hi", page: 0, anchorY: 0, color: "#fff" }];
  }
  commentRects(_i: number): Array<unknown> {
    this.#rec("commentRects");
    return [];
  }
  cellAt(): null {
    return null;
  }
  sheets: Array<unknown> = [];
  sheetInfo(): Array<unknown> {
    return this.sheets;
  }
  // read (sync — worker.ts does `value = fn.apply(v, args)` with NO await, so the
  // wasm export is sync; the Viewer/InProcessEngine `await` is defensive).
  docHitTest(loc: { surface: number }, x: number): unknown {
    this.#rec("docHitTest");
    return { kind: "text", surface: loc.surface, pos: { para: loc.surface, byte: x } };
  }
  // notify
  docSetSelection(_sel: unknown): void {
    this.#rec("docSetSelection");
  }
  // font
  fontFamiliesUsed(): string[] {
    return ["Calibri"];
  }
  addFontAlias(_a: string, _b: string): void {}
  loadFont(): void {}
  // tier-2
  paintGridViewport(): void {
    this.#rec("paintGridViewport");
  }
  renderChartToCanvas(): boolean {
    this.#rec("renderChartToCanvas");
    return true;
  }
  setImageBitmap(): void {}
  // A sentinel image-refs payload so the facade conformance
  // test can assert verbatim forwarding (InProcess) + RPC round-trip (Remote).
  readonly imageRefsSentinel = [{ relId: "rId1", mime: "image/png", bytes: new Uint8Array([1, 2, 3, 4]) }];
  imageRefs(): unknown[] {
    return this.imageRefsSentinel;
  }
  clearImageBytes(): void {}
  free(): void {}
}

/** A Transport that routes request/notify to a backend via structuredClone. */
class MockTransport implements Transport {
  readonly requests: string[] = [];
  readonly notifies: string[] = [];
  #backend: Record<string, ((...a: unknown[]) => unknown) | undefined>;
  #evt = new Set<(e: TransportEvent) => void>();
  #dead = new Set<(e: Error) => void>();
  constructor(backend: object) {
    this.#backend = backend as Record<string, ((...a: unknown[]) => unknown) | undefined>;
  }
  request(method: string, args: unknown[]): Promise<unknown> {
    this.requests.push(method);
    const fn = this.#backend[method];
    if (typeof fn !== "function") return Promise.reject(new Error(`unknown worker method: ${method}`));
    if (method === "runLayout") {
      // stream one pageReady then resolve, mirroring worker.ts
      for (const h of this.#evt) h({ event: "pageReady", gen: args[0] as number, payload: 0 });
    }
    const value = fn.apply(this.#backend, args.map((a) => structuredClone(a)));
    return Promise.resolve(structuredClone(value));
  }
  notify(method: string, args: unknown[]): void {
    this.notifies.push(method);
    const fn = this.#backend[method];
    if (typeof fn === "function") fn.apply(this.#backend, args.map((a) => structuredClone(a)));
  }
  onEvent(h: (e: TransportEvent) => void): () => void {
    this.#evt.add(h);
    return () => this.#evt.delete(h);
  }
  onDead(h: (e: Error) => void): () => void {
    this.#dead.add(h);
    return () => this.#dead.delete(h);
  }
  dispose(): void {}
}

const inProcViewer = (w: FakeWasm): Viewer => new (Viewer as unknown as { new (w: unknown): Viewer })(w);
// The local #wasm is the main-thread replay/decode-side helper even in worker
// mode (createWorkerBacked constructs a real WasmViewer for it); a bare stand-in
// suffices for pure-RPC reads, but load() runs #decodeImagesInBackground against
// it, so pass a FakeWasm (imageRefs/clearImageBytes present) for load tests.
const workerViewer = (t: Transport, localWasm: object = {}): Viewer =>
  Viewer.withTransport(t, localWasm as never);

// A canvas stub whose getContext returns a no-op 2D context (empty display list
// replays to nothing — the fallback path must not throw).
function fakeCanvas(): HTMLCanvasElement {
  const ctx = new Proxy({}, { get: () => () => undefined }) as unknown as CanvasRenderingContext2D;
  return { getContext: () => ctx } as unknown as HTMLCanvasElement;
}

describe("layoutTruncatedAt normalization", () => {
  it("undefined (wasm None) becomes null through both engine arms", async () => {
    const inproc = new InProcessEngine(new FakeWasm() as never);
    const remote = new RemoteEngine(new MockTransport(new FakeWasm()));
    expect(await inproc.layoutTruncatedAt()).toBeNull();
    expect(await remote.layoutTruncatedAt()).toBeNull();
    // RED: a raw forward would surface undefined, and a consumer's
    // `=== null` "complete" check would misread a truncated layout.
  });
});

describe("capability detection", () => {
  it("InProcessEngine advertises all three capabilities; RemoteEngine none", () => {
    const inproc = new InProcessEngine(new FakeWasm() as never);
    const remote = new RemoteEngine(new MockTransport(new FakeWasm()));
    expect(inproc.capabilities).toEqual({ localPaint: true, localChartRaster: true, inProcessDoc: true });
    expect(remote.capabilities).toEqual({ localPaint: false, localChartRaster: false, inProcessDoc: false });
    // RED: if Remote advertised localPaint it would take the fast path and crash
    // on a non-transferable ctx; if InProcess lacked it, it would needlessly replay.
  });
});

describe("tier-1 interface conformance (both impls satisfy the facade)", () => {
  it("linkRects / hitTest resolve equivalently through InProcess and Remote", async () => {
    const beLocal = new FakeWasm();
    const beRemote = new FakeWasm();
    const inproc = new InProcessEngine(beLocal as never);
    const remote = new RemoteEngine(new MockTransport(beRemote));

    expect(await inproc.linkRects(3)).toEqual(await remote.linkRects(3));
    expect(await inproc.docHitTest({ surface: 1 }, 7, 0, "char")).toEqual(
      await remote.docHitTest({ surface: 1 }, 7, 0, "char"),
    );
    expect(await inproc.bookmarkPosition("top")).toEqual(await remote.bookmarkPosition("top"));
    // RED: a dropped/inverted branch makes Remote return a different shape.
  });

  it("linkAt asks the engine, and an engine without it answers from the rects of the page", async () => {
    class LinkWasm extends FakeWasm {
      docLinkAt(loc: { surface: number }, x: number, y: number): string | null {
        return x < 100 ? `anchor:${loc.surface}/${x}/${y}` : null;
      }
    }
    const arms = (w: () => FakeWasm) => [
      new InProcessEngine(w() as never),
      new RemoteEngine(new MockTransport(w())),
    ];
    for (const engine of arms(() => new LinkWasm())) {
      expect(await engine.linkAt({ surface: 2 }, 7, 8)).toBe("anchor:2/7/8");
      expect(await engine.linkAt({ surface: 2 }, 107, 8)).toBeNull();
    }
    // Its rect goes from 3 to 13 on page 3, both edges included.
    for (const stale of arms(() => new FakeWasm())) {
      expect(await stale.linkAt({ surface: 3 }, 13, 10)).toBe("url:https://x");
      expect(await stale.linkAt({ surface: 3 }, 14, 10)).toBeNull();
    }
  });

  it("imageRefs — InProcess forwards the local wasm array verbatim; Remote round-trips it", async () => {
    const beLocal = new FakeWasm();
    const beRemote = new FakeWasm();
    const inproc = new InProcessEngine(beLocal as never);
    const remote = new RemoteEngine(new MockTransport(beRemote));

    // InProcess forwards the SAME array the local wasm returns (verbatim, ===).
    const local = inproc.imageRefs();
    expect(local).toBe(beLocal.imageRefsSentinel); // RED: a copy/wrap breaks byte-identity
    expect(Array.isArray(local) ? local[0] : null).toEqual({ relId: "rId1", mime: "image/png", bytes: new Uint8Array([1, 2, 3, 4]) });

    // Remote round-trips relId/mime/bytes through the clone boundary (RPC).
    const viaRpc = await remote.imageRefs();
    expect(viaRpc).toEqual(local); // RED before RemoteEngine.imageRefs exists → "not a function"
    expect(viaRpc).not.toBe(local); // crossed a clone boundary — distinct graph
  });
});

describe("what a workbook says of its sheets", () => {
  const xlsx = new TextEncoder().encode("PK\u0003\u0004xl/workbook.xml");
  const both = (wasm: () => object): Viewer[] => [
    inProcViewer(wasm() as FakeWasm),
    workerViewer(new MockTransport(wasm()), new FakeWasm()),
  ];

  it("goes through both engine arms", async () => {
    const sheet = { name: "A", kind: "chart", firstPage: 0, pageCount: 1, maxRow: 3, state: "hidden", tabColor: "#FF0000" };
    const wasm = () => Object.assign(new FakeWasm(), { sheets: [sheet], activeSheet: () => 2 });
    for (const viewer of both(wasm)) {
      expect((await viewer.load(xlsx)).activeSheet).toBe(2);
      expect(await viewer.sheetInfo()).toEqual([sheet]);
    }
  });

  it("is filled in where an older engine says less", async () => {
    const sheet = { name: "A", firstPage: 0, pageCount: 1 };
    for (const viewer of both(() => Object.assign(new FakeWasm(), { sheets: [sheet] }))) {
      expect((await viewer.load(xlsx)).activeSheet).toBe(0);
      expect(await viewer.sheetInfo()).toEqual([{ ...sheet, kind: "cells", maxRow: 0, state: "visible", tabColor: null }]);
    }
  });

  it("no other document has an active sheet", async () => {
    expect(await inProcViewer(new FakeWasm()).load(new Uint8Array([1, 2, 3]))).not.toHaveProperty("activeSheet");
  });
});

describe("what people wrote to the slides of a deck", () => {
  const pptx = new TextEncoder().encode("PK\u0003\u0004ppt/presentation.xml");
  const both = (wasm: () => object): Viewer[] => [
    inProcViewer(wasm() as FakeWasm),
    workerViewer(new MockTransport(wasm()), new FakeWasm()),
  ];
  const para = (...texts: string[]) => ({ kind: "para", para: { runs: texts.map((text) => ({ text })), level: 0 } });

  it("goes through both engine arms", async () => {
    const blocks = [para("one ", "word"), para(), para("line\nbreak")];
    const deck = () =>
      Object.assign(new FakeWasm(), {
        hiddenSlides: () => [1],
        hasSlideNotes: () => true,
        slideNotes: (idx: number) => (idx === 2 ? { blocks } : null),
      });
    for (const viewer of both(deck)) {
      expect((await viewer.load(pptx)).hiddenSlides).toEqual([1]);
      expect(await viewer.hasSlideNotes()).toBe(true);
      expect(await viewer.slideNotes(0)).toBeNull();
      expect(await viewer.slideNotes(2)).toEqual({ text: "one word\n\nline\nbreak", blocks });
      expect(await viewer.comments()).toHaveLength(1);
    }
  });

  it("is nothing with an older engine, and in any other document", async () => {
    for (const viewer of both(() => new FakeWasm())) {
      expect((await viewer.load(pptx)).hiddenSlides).toEqual([]);
      expect(await viewer.hasSlideNotes()).toBe(false);
      expect(await viewer.slideNotes(0)).toBeNull();
    }
    const deck = Object.assign(new FakeWasm(), { hasSlideNotes: () => true, slideNotes: () => ({ blocks: [] }) });
    const viewer = inProcViewer(deck);
    expect(await viewer.load(new Uint8Array([1, 2, 3]))).not.toHaveProperty("hiddenSlides");
    expect(await viewer.hasSlideNotes()).toBe(false);
    expect(await viewer.slideNotes(0)).toBeNull();
  });
});

describe("mode-conformance (Viewer in-process vs worker, tier-1 equivalence)", () => {
  it("linkRects / hitTest are equal in both modes (the latent-read correctness gain)", async () => {
    const local = inProcViewer(new FakeWasm());
    const worker = workerViewer(new MockTransport(new FakeWasm()));

    expect(await worker.linkRects(2)).toEqual(await local.linkRects(2));
    expect(await worker.hitTest({ surface: 1 }, 5, 0, "char")).toEqual(
      await local.hitTest({ surface: 1 }, 5, 0, "char"),
    );
    // RED (the silent-empty bug): if the worker read the empty LOCAL wasm instead
    // of RPCing, worker.linkRects would be [] while in-process returns data.
  });

  it("worker linkRects ROUTES over the transport (not a local read)", async () => {
    const t = new MockTransport(new FakeWasm());
    const worker = workerViewer(t);
    await worker.linkRects(0);
    expect(t.requests).toContain("linkRects"); // RED: bypass persists → no RPC
  });
});

describe("worker-mode grid paint (record + replay, NOT unsupported)", () => {
  it("worker paintGridViewport RESOLVES and ROUTES recordGridViewport over the transport", async () => {
    const t = new MockTransport(new FakeWasm());
    const worker = workerViewer(t);
    // Was a LOUD EngineUnsupportedError throw (no grid record primitive); worker
    // mode now uses the compose-fallback (record off-thread + replay), mirroring
    // renderPage. It must resolve and drive the record RPC per frame.
    await expect(worker.paintGridViewport(0, fakeCanvas(), 0, 0, 100, 100, 1)).resolves.toBeUndefined();
    expect(t.requests).toContain("recordGridViewport");
    // RED: reverting to the throw, or bypassing the RPC (no off-thread record).
  });

  it("in-process paintGridViewport does NOT throw and takes the local-paint fast path (NO record)", async () => {
    const w = new FakeWasm();
    const local = inProcViewer(w);
    await expect(local.paintGridViewport(0, fakeCanvas(), 0, 0, 100, 100, 1)).resolves.toBeUndefined();
    expect(w.calls).toContain("paintGridViewport"); // direct-to-canvas fast path
    expect(w.calls).not.toContain("recordGridViewport"); // never records in-process
  });

  it("a metafile on a grid is drawn as large as it shows, in both modes", async () => {
    // Its frame is 30 by 40, at two device pixels each and a zoom of 3, and half as much again
    // for the next zoom.
    const size = ["emf-pic:sml::0::rId1", 30 * 6 * 1.5, 40 * 6 * 1.5];
    const grid = () => {
      let a = 2;
      const known: Record<string, unknown> = { scale: (x: number) => void (a *= x), restore: () => void (a = 2), getTransform: () => ({ a }) };
      const ctx = new Proxy({}, { get: (_, name) => known[name as string] ?? (() => undefined) });
      return { getContext: () => ctx } as unknown as HTMLCanvasElement;
    };
    const drawn: unknown[][] = [];
    const wasm = Object.assign(new FakeWasm(), {
      // OP_DRAW_IMAGE, the image, x, y, width, height
      recordGridViewport: () => ({ opcodes: new Float64Array([34, 0, 1, 2, 30, 40]), strings: ["emf-pic:sml::0::rId1"] }),
      takeEmfPaintRequests: () => [{ key: "emf-pic:sml::0::rId1", dw: 30, dh: 40 }],
      rasterizeEmf: (...of: unknown[]) => void drawn.push(of),
      renderEmfToCanvas: (key: string, _ctx: unknown, w: number, h: number) => !drawn.push([key, w, h]),
    });
    await workerViewer(new MockTransport(wasm)).paintGridViewport(0, grid(), 0, 0, 100, 100, 3);
    await vi.waitFor(() => expect(drawn).toEqual([size]), 5000);
    vi.stubGlobal("OffscreenCanvas", class { getContext = () => ({}); });
    try {
      await inProcViewer(wasm).paintGridViewport(0, grid(), 0, 0, 100, 100, 3);
      await vi.waitFor(() => expect(drawn).toEqual([size, size]), 5000);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it.each(["the page", "a worker"])("a metafile is copied sharper than the page shows it, in %s", async (where) => {
    let open = 0;
    const bitmap = (width: number, height: number, drawn: unknown[][] = []) => (open++, { width, height, drawn, close: () => void open-- });
    vi.stubGlobal("OffscreenCanvas", class {
      drawn: unknown[][] = [];
      constructor(public width: number, public height: number) {}
      getContext = () => new Proxy({}, { get: (_, name) => (...of: unknown[]) => void this.drawn.push([name, ...of]) });
      transferToImageBitmap = () => bitmap(this.width, this.height, this.drawn);
    });
    let canDraw = true;
    const wasm = Object.assign(new FakeWasm(), {
      // The third picture "rIdEmf" of the second page: 90 by 40 px, in a box of 100 by 50.
      docRecordPicture: (page: number, key: string, index: number) =>
        page === 1 && key === "rIdEmf" && index === 2
          ? { opcodes: new Float64Array([34, 0, 5, 5, 90, 40]), strings: ["emf-pic:rIdEmf"], wPx: 100, hPx: 50 }
          : null,
      renderEmfToCanvas: () => canDraw,
      rasterizeEmf: (_key: string, w: number, h: number) => (canDraw ? bitmap(w, h) : null),
    });
    // A bitmap comes from a worker as it is, not as a copy.
    const worker = new MockTransport(wasm);
    const request = worker.request.bind(worker);
    worker.request = (method, args) => (method === "rasterizeEmf" ? Promise.resolve(wasm.rasterizeEmf(...(args as [string, number, number]))) : request(method, args));
    const viewer = where === "the page" ? inProcViewer(wasm) : workerViewer(worker);
    const picture = { page: 1, kind: "inlineImage", key: "rIdEmf", index: 2 } as const;
    try {
      const shown = await viewer.pictureAsShown(picture, 4);
      expect([shown?.wPx, shown?.hPx, shown?.bitmap.width, shown?.bitmap.height]).toEqual([100, 50, 400, 200]);
      const [, raster, ...at] = (shown?.bitmap as unknown as { drawn: unknown[][] }).drawn.filter((call) => call[0] === "drawImage").at(-1)!;
      expect([raster, at]).toMatchObject([{ width: 360, height: 160 }, [5, 5, 90, 40]]);
      expect(open).toBe(1); // what was made for the copy is closed, but for the copy
      expect(await viewer.pictureAsShown({ ...picture, index: 0 }, 4)).toBeNull();
      canDraw = false;
      expect(await viewer.pictureAsShown(picture, 4)).toBeNull(); // and not a placeholder
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it.each(["the page", "a worker"])("the metafiles of a document stay within a gigabyte, in %s", async (where) => {
    vi.stubGlobal("performance", { now: () => now });
    let now = 0;
    // What the pictures take that are not closed, and the one that a drawing finds for a key.
    let pixels = 0;
    const kept = new Map<string, { width: number }>();
    const bitmap = (width: number, height: number) => {
      pixels += width * height;
      return { width, height, close() { pixels -= this.width * this.height; this.width = this.height = 0; } };
    };
    vi.stubGlobal("OffscreenCanvas", class {
      constructor(public width: number, public height: number) {}
      getContext = () => ({});
      transferToImageBitmap = () => bitmap(this.width, this.height);
    });
    let shown: string[] = [];
    const wasm = Object.assign(new FakeWasm(), {
      renderPage: () => undefined,
      renderPageDisplayList: () => ({ opcodes: new Float64Array(shown.flatMap((_, i) => [34, i, 0, 0, 800, 1000])), strings: shown }),
      takeEmfPaintRequests: () => shown.map((key) => ({ key, dw: 800, dh: 1000 })),
      setImageBitmap: (key: string, picture: { width: number }) => void kept.set(key, picture),
      dropImageBitmap: (key: string) => void kept.delete(key),
      renderEmfToCanvas: () => true,
      rasterizeEmf: (_key: string, w: number, h: number) => bitmap(w, h),
    });
    const drawn = new Map<string, number>();
    const context = { getTransform: () => ({ a: 2 }), drawImage: (picture: { width: number }) => void drawn.set("last", picture.width) };
    const ctx = new Proxy({}, { get: (_, name) => context[name as keyof typeof context] ?? (() => undefined) });
    const canvas = { getContext: () => ctx } as unknown as HTMLCanvasElement;
    // A bitmap comes from a worker as it is, not as a copy.
    const worker = new MockTransport(wasm);
    const request = worker.request.bind(worker);
    worker.request = (method, args) => (method === "rasterizeEmf" ? Promise.resolve(wasm.rasterizeEmf(...(args as [string, number, number]))) : request(method, args));
    const viewer = where === "the page" ? inProcViewer(wasm) : workerViewer(worker);
    /** Draws a page with the pictures `keys` until it stays as it is, and gives how wide the last one is. */
    const width = async (...keys: string[]) => {
      shown = keys.map((key) => `emf-pic:${key}`);
      for (let made = -1; made !== rasters; ) {
        made = rasters;
        await viewer.renderPage(0, canvas);
        await new Promise((done) => setTimeout(done, 5));
      }
      now += 3000;
      return where === "the page" ? kept.get(shown.at(-1)!)?.width : drawn.get("last");
    };
    let rasters = 0;
    viewer.on("imageReady", () => void rasters++);
    try {
      // A long document: each page has a picture of 2,400 by 3,000, and so has the first when
      // the reader comes back to it.
      for (let page = 0; page < 100; page++) expect(await width(`page${page}`)).toBe(2400);
      expect(await width("page0")).toBe(2400);
      expect(pixels).toBeLessThan(2 ** 28);
      // A page with 300 of them. The last ones have a pixel each.
      await width(...Array.from({ length: 300 }, (_, i) => `one${i}`));
      expect(pixels).toBeLessThan(2 ** 28 + 300);
      expect(rasters).toBe(101 + 300);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it.each(["the page", "a worker"])("says when the pictures of a page are there, in %s", async (where) => {
    const later = <T>(what: T) => new Promise<T>((done) => setTimeout(() => done(what), 5));
    vi.stubGlobal("createImageBitmap", () => later({ width: 4, height: 3, close() {} }));
    vi.stubGlobal("OffscreenCanvas", class {
      constructor(public width: number, public height: number) {}
      getContext = () => ({});
      transferToImageBitmap = () => ({ width: this.width, height: this.height, close() {} });
    });
    const document = new Uint8Array([1, 2, 3]);
    let canDraw = true;
    const there = new Set<string>();
    const wasm = Object.assign(new FakeWasm(), {
      renderPage: () => undefined,
      renderPageDisplayList: () => ({ opcodes: new Float64Array([34, 0, 0, 0, 80, 100]), strings: ["emf-pic:drawing"] }),
      takeEmfPaintRequests: () => [{ key: "emf-pic:drawing", dw: 80, dh: 100 }],
      renderEmfToCanvas: () => canDraw,
      rasterizeEmf: (_key: string, width: number, height: number) => (canDraw ? { width, height, close() {} } : null),
    });
    // A bitmap comes from a worker as it is, not as a copy.
    const worker = new MockTransport(wasm);
    const request = worker.request.bind(worker);
    worker.request = (method, args) => (method === "rasterizeEmf" ? later(wasm.rasterizeEmf(...(args as [string, number, number]))) : request(method, args));
    const viewer = where === "the page" ? inProcViewer(wasm) : workerViewer(worker, new FakeWasm());
    viewer.on("imageReady", (key) => void there.add(key));
    try {
      await viewer.load(document);
      expect([...there]).toEqual([]);
      // Its photo is decoded after the load, and the drawing made after the paint.
      expect(await viewer.picturesSettled()).toBe(1);
      expect([...there]).toEqual(["rId1"]);
      await viewer.renderPage(0, fakeCanvas());
      expect(await viewer.picturesSettled()).toBe(2);
      expect([...there]).toEqual(["rId1", "emf-pic:drawing"]);
      // Now the page has all.
      await viewer.renderPage(0, fakeCanvas());
      expect(await viewer.picturesSettled()).toBe(2);
      // One that cannot be drawn does not hold anybody up.
      canDraw = false;
      await viewer.load(document);
      expect(await viewer.picturesSettled()).toBe(3);
      await viewer.renderPage(0, fakeCanvas());
      expect(await viewer.picturesSettled()).toBe(3);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("recordGridViewport round-trips both arms; a non-SML wasm returns an empty list", async () => {
    // InProcess arm forwards to the wasm export.
    const w = new FakeWasm();
    const inproc = new InProcessEngine(w as never);
    expect((await inproc.recordGridViewport(0, 0, 0, 100, 100, 1)).opcodes).toBeInstanceOf(Float64Array);
    expect(w.calls).toContain("recordGridViewport");
    // Remote arm RPCs the worker.
    const t = new MockTransport(new FakeWasm());
    const remote = new RemoteEngine(t as never);
    await remote.recordGridViewport(0, 0, 0, 100, 100, 1);
    expect(t.requests).toContain("recordGridViewport");
    // typeof-guard: a docx/pptx-only wasm (no recordGridViewport export) yields
    // an empty list rather than throwing a conformance failure.
    const bare = new InProcessEngine({} as never);
    const enc = await bare.recordGridViewport(0, 0, 0, 100, 100, 1);
    expect(enc.opcodes.length).toBe(0);
    expect(enc.strings).toEqual([]);
  });
});

describe("tier-2 transparent fallback", () => {
  it("worker renderPage does NOT throw and drives recordPage + replay", async () => {
    const t = new MockTransport(new FakeWasm());
    const worker = workerViewer(t);
    await expect(worker.renderPage(0, fakeCanvas())).resolves.toBeUndefined();
    // The fallback recorded the page as a display list over the transport.
    expect(t.requests).toContain("renderPageDisplayList");
    // RED: renderPage throwing/blanking in worker mode without invoking replay.
  });

  it("draws a page without the marks of the moment only if it is asked to, in either mode", async () => {
    const [local, worker] = [new FakeWasm(), new FakeWasm()];
    const asked: unknown[] = [];
    Object.assign(local, { renderPage: (_idx: number, _canvas: unknown, marks: boolean) => asked.push(marks) });
    Object.assign(worker, {
      renderPageDisplayList: (_idx: number, marks: boolean) => {
        asked.push(marks);
        return { opcodes: new Float64Array(), strings: [] };
      },
    });
    for (const viewer of [inProcViewer(local), workerViewer(new MockTransport(worker))]) {
      await viewer.renderPage(0, fakeCanvas());
      await viewer.renderPage(0, fakeCanvas(), { marks: false });
    }
    expect(asked).toEqual([true, false, true, false]);
  });

  it("worker renderChartToCanvas returns false (degraded clean-skip, not a throw)", async () => {
    const worker = workerViewer(new MockTransport(new FakeWasm()));
    const ctx = new Proxy({}, { get: () => () => undefined }) as unknown as CanvasRenderingContext2D;
    await expect(worker.renderChartToCanvas("chart::rId1", ctx, 10, 10, 4)).resolves.toBe(false);
    // RED: throwing or attempting to ship a live ctx over RPC.
  });

  it("in-process renderPage uses the local-paint fast path (no display-list record)", async () => {
    const w = new FakeWasm();
    const local = inProcViewer(w);
    // FakeWasm has no renderPage → the fast path calls it; add a spy method.
    (w as unknown as { renderPage: () => void }).renderPage = () => w.calls.push("renderPage");
    await local.renderPage(0, fakeCanvas());
    expect(w.calls).toContain("renderPage");
    expect(w.calls).not.toContain("renderPageDisplayList"); // RED: needless replay in-process
  });
});

describe("EMF raster cache — rasterizeEmf facade conformance", () => {
  it("InProcess returns null when the wasm export is absent (feature-off / stale wasm build)", async () => {
    const inproc = new InProcessEngine(new FakeWasm() as never);
    await expect(inproc.rasterizeEmf("emf-pic:rId7", 100, 50)).resolves.toBeNull();
    // RED: throwing (or fabricating a bitmap) instead of the typeof-guard null
    // degrade — the caller keeps the placeholder, never crashes.
  });

  it("InProcess returns null when renderEmfToCanvas reports false; the bitmap only on true", async () => {
    const sentinel = { width: 100, height: 50 } as unknown as ImageBitmap;
    class FakeOffscreenCanvas {
      getContext(): unknown {
        return new Proxy({}, { get: () => () => undefined });
      }
      transferToImageBitmap(): ImageBitmap {
        return sentinel;
      }
    }
    vi.stubGlobal("OffscreenCanvas", FakeOffscreenCanvas);
    try {
      const w = new FakeWasm() as unknown as Record<string, unknown>;
      // `false` = unknown key (doc switched mid-flight) / degenerate dims.
      w.renderEmfToCanvas = () => false;
      await expect(new InProcessEngine(w as never).rasterizeEmf("emf-pic:gone", 100, 50)).resolves.toBeNull();
      // RED: handing back the fully-TRANSPARENT canvas — registering it would
      // make the EMF vanish and the policy would never re-raster at that size.
      w.renderEmfToCanvas = () => true;
      await expect(new InProcessEngine(w as never).rasterizeEmf("emf-pic:rId7", 100, 50)).resolves.toBe(sentinel);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("Remote issues the 'rasterizeEmf' RPC and returns the (Transferable) result", async () => {
    const be = new FakeWasm() as unknown as Record<string, unknown>;
    be.rasterizeEmf = (_key: string, pxW: number, pxH: number) => ({ width: pxW, height: pxH });
    const t = new MockTransport(be as object);
    const remote = new RemoteEngine(t);
    const bm = await remote.rasterizeEmf("emf-pic:rId7", 120, 60);
    expect(t.requests).toContain("rasterizeEmf"); // RED: a local read / no RPC
    expect(bm).toEqual({ width: 120, height: 60 });
  });

  it("Remote degrades to null on a STALE worker bundle (unknown-method rejection)", async () => {
    // FakeWasm backend has no rasterizeEmf → MockTransport rejects like the
    // real worker's generic dispatcher would on an old bundle.
    const remote = new RemoteEngine(new MockTransport(new FakeWasm()));
    await expect(remote.rasterizeEmf("emf-pic:rId7", 100, 50)).resolves.toBeNull();
    // RED: the rejection propagating — the Viewer's raster executor would
    // reject unhandled instead of keeping the placeholder.
  });
});

describe("load routing (xlsx/pptx worker-ready, kills the bypass)", () => {
  it("worker load(xlsx) routes loadXlsx over the transport, not the local wasm", async () => {
    const t = new MockTransport(new FakeWasm());
    const worker = workerViewer(t, new FakeWasm());
    // xlsx sniff: a ZIP header + the xl/workbook.xml part-name needle.
    const bytes = new Uint8Array([0x50, 0x4b, 0x03, 0x04, ...new TextEncoder().encode("xl/workbook.xml")]);
    const info = await worker.load(bytes);
    expect(info.documentKind).toBe("excel");
    expect(t.requests).toContain("loadXlsx"); // RED: the #wasm.loadXlsx bypass persists
    // The rules of a workbook can ask what day it is, so it is told before any page is made.
    const order = t.requests.filter((request) => ["loadXlsx", "setNow", "runLayout"].includes(request));
    expect(order).toEqual(["loadXlsx", "setNow", "runLayout"]);
  });
});
