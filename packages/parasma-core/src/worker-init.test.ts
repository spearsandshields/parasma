/**
 * The worker's __init boot branch initialises wasm from the
 * main-resolved input (object form, warn-free) and, with no config (null arg),
 * runs init() ZERO-args = today's behavior. worker.ts registers self.onmessage
 * at import time; we provide a fake `self` + a mocked glue and dispatch a
 * synthetic __init message. Each case uses a fresh module so the worker's
 * memoized `ready` singleton does not carry over.
 *
 * And what the worker draws EMF pictures with, whose canvases do not see the
 * fonts of the page.
 */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

const { initSpy, wasm } = vi.hoisted(() => ({
  initSpy: vi.fn((..._a: unknown[]) => Promise.resolve({})),
  /** What the wasm Viewer has besides, for one case. */
  wasm: {} as Record<string, unknown>,
}));

vi.mock("./wasm/parasma_wasm.js", () => {
  class Viewer {
    constructor() {
      Object.assign(this, wasm);
    }
    free(): void {}
  }
  return { default: initSpy, Viewer };
});

type WorkerOnMessage = (ev: { data: unknown }) => Promise<void> | void;

async function bootWorker(fonts?: Set<unknown>): Promise<{ dispatch: WorkerOnMessage; posted: unknown[] }> {
  vi.resetModules();
  initSpy.mockClear();
  const posted: unknown[] = [];
  const fakeSelf = {
    onmessage: null as WorkerOnMessage | null,
    postMessage: (m: unknown) => posted.push(m),
    fonts,
  };
  vi.stubGlobal("self", fakeSelf);
  await import("./worker");
  if (!fakeSelf.onmessage) throw new Error("worker did not register self.onmessage");
  return { dispatch: fakeSelf.onmessage, posted };
}

beforeEach(() => {
  initSpy.mockClear();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe("worker __init boot branch", () => {
  it("inits wasm from a URL as { module_or_path } and replies pong", async () => {
    const { dispatch, posted } = await bootWorker();
    const url = new URL("https://x/w.wasm");
    await dispatch({ data: { kind: "req", id: 1, method: "__init", args: [url] } });
    expect(initSpy).toHaveBeenCalledTimes(1);
    expect(initSpy.mock.calls[0]![0]).toEqual({ module_or_path: url });
    expect(posted[0]).toEqual({ kind: "res", id: 1, ok: true, value: "pong" });
  });

  it("with a null arg (no-config) inits with ZERO args (RED if the default threads an input)", async () => {
    const { dispatch } = await bootWorker();
    await dispatch({ data: { kind: "req", id: 1, method: "__init", args: [null] } });
    expect(initSpy).toHaveBeenCalledTimes(1);
    expect(initSpy.mock.calls[0]!.length).toBe(0);
  });
});

describe("worker rasterizeEmf", () => {
  class FakeFontFace {
    constructor(
      readonly family: string,
      readonly bytes: Uint8Array,
      readonly cut: { weight: string; style: string },
    ) {}
    load(): Promise<this> {
      return this.bytes.length > 0 ? Promise.resolve(this) : Promise.reject(new Error("no font"));
    }
  }
  const bold = { family: "carlito", weight: 700, italic: false, bytes: new Uint8Array([1]) };
  const italic = { family: "carlito", weight: 400, italic: true, bytes: new Uint8Array([2]) };

  it("draws with the loaded fonts of its pictures, and with new ones after they were replaced", async () => {
    const fonts = new Set<FakeFontFace>();
    const drawnWith: Array<Array<[string, string, string, number]>> = [];
    let loaded = [bold, italic, { ...bold, family: "broken", bytes: new Uint8Array() }];
    const emfFonts = vi.fn(() => loaded);
    Object.assign(wasm, {
      emfFonts,
      loadFont: () => undefined,
      renderEmfToCanvas: () => !!drawnWith.push([...fonts].map((f) => [f.family, f.cut.weight, f.cut.style, f.bytes[0]!])),
    });
    vi.stubGlobal("FontFace", FakeFontFace);
    vi.stubGlobal("OffscreenCanvas", class {
      getContext = () => ({});
      transferToImageBitmap = () => ({});
    });
    const warned = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    const { dispatch } = await bootWorker(fonts);
    const draw = (id: number) => dispatch({ data: { kind: "req", id, method: "rasterizeEmf", args: ["emf-pic:rId1", 10, 10] } });

    await draw(1);
    await draw(2);
    const first = [["carlito", "700", "normal", 1], ["carlito", "400", "italic", 2]];
    expect(drawnWith).toEqual([first, first]);
    expect(emfFonts).toHaveBeenCalledTimes(1);
    expect(warned).toHaveBeenCalledTimes(1);

    loaded = [{ ...bold, bytes: new Uint8Array([3]) }];
    await dispatch({ data: { kind: "req", id: 3, method: "loadFont", args: [] } });
    await draw(4);
    expect(drawnWith[2]).toEqual([["carlito", "700", "normal", 3]]);
    warned.mockRestore();
    for (const name of Object.keys(wasm)) delete wasm[name];
  });
});
