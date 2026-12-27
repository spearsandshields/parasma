import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { Viewer, type DocumentInfo, type ObjectRef, type SheetInfo } from "@parasma/core";
import { mountViewer } from "../../snippet/src/mount";
import { ParasmaViewerElement } from "../../snippet/src/element";
import type { MountOptions, ViewerHandle } from "../../snippet/src/types";
import { ParasmaViewer } from "./index";

/**
 * The real kernel and the real viewer of `@parasma/snippet` over a stand-in for the engine.
 * They are tested here because the tests of this package have a document, and those of the
 * snippet have none.
 */

const info: DocumentInfo = { documentKind: "word", pageSize: { widthPx: 10, heightPx: 10 } };
const picture: ObjectRef = { page: 0, kind: "picture", key: "rId1", index: 0 };
/** It can read any bytes, but for none at all, which is what every URL has here. */
const engine = {
  load: (bytes: Uint8Array) => (bytes.length ? Promise.resolve(info) : Promise.reject(new Error("no document"))),
  hitTestObject: async () => ({ object: picture, rect: { x: 0, y: 0, w: 1, h: 1 } }),
  on: () => () => {},
  destroy() {},
} as Partial<Viewer>;

/** It has nothing of whatever else it is asked for. A `then` would make it a promise. */
const standIn = (engine: Partial<Viewer>): Viewer =>
  new Proxy(engine, { get: (own, key) => Reflect.get(own, key) ?? (key === "then" ? undefined : () => []) }) as Viewer;

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("fetch", async (url: string) => new Response("", { status: url.startsWith("/missing") ? 404 : 200 }));
  vi.spyOn(Viewer, "create").mockResolvedValue(standIn(engine));
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

const settle = () => new Promise((done) => setTimeout(done, 20));

/** The errors that a viewer with these options tells once `act` is done. */
async function told(options: MountOptions, act?: (handle: ViewerHandle) => unknown): Promise<string[]> {
  const handle = await mountViewer(document.body, options);
  const errors: string[] = [];
  handle.on("error", (e) => errors.push((e as Error).message));
  await act?.(handle);
  await settle();
  await handle.destroy();
  return errors;
}

const failing = ["/missing.docx", "/broken.docx"];

it.each(failing)("a viewer whose src fails to load tells it once: %s", async (src) => {
  expect(await told({ src })).toHaveLength(1);
});

it.each(failing)("so does a call of loadUrl, which rejects as well: %s", async (url) => {
  expect(await told({}, (handle) => expect(handle.loadUrl(url)).rejects.toThrow())).toHaveLength(1);
});

it("tells once that a file of the explorer cannot be loaded, or not even be had", async () => {
  const open = (id: string) => (id === "gone" ? Promise.reject(new Error("gone")) : id);
  const entries = ["/broken.docx", "gone"].map((id) => ({ id, name: id, folder: "" }));
  const click = (handle: ViewerHandle, id: string) =>
    handle.dom.stage.querySelector<HTMLElement>(`[data-id="${id}"]`)!.click();
  for (const [id, message] of [["/broken.docx", "no document"], ["gone", "gone"]]) {
    expect(await told({ explorer: { entries, open } }, (handle) => click(handle, id))).toEqual([message]);
  }
});

it("a src that another file overtakes is no error", async () => {
  expect(await told({ src: "/broken.docx" }, (handle) => handle.load(Uint8Array.of(1)))).toEqual([]);
});

it("the element tells it once too, for the src that it has and for one that it gets", async () => {
  customElements.define("parasma-viewer", ParasmaViewerElement);
  const el = document.createElement("parasma-viewer");
  const errors: string[] = [];
  el.addEventListener("parasma-error", (e) => errors.push((e as CustomEvent<Error>).detail.message));
  el.setAttribute("src", "/broken.docx");
  document.body.append(el);
  await settle();
  expect(errors).toEqual(["no document"]);
  el.setAttribute("src", "/missing.docx");
  await settle();
  expect(errors).toHaveLength(2);
});

it("the component tells a source once, its reader too, and the next one once again", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const root = createRoot(document.body);
  const errors: unknown[] = [];
  const show = (source: Uint8Array) =>
    act(async () => {
      root.render(createElement(ParasmaViewer, { source, onError: (e) => errors.push((e as Error).message) }));
      await settle();
    });
  await show(new Uint8Array());
  expect(errors).toEqual(["no document"]);
  expect(document.querySelector("[data-error] .ps-error-msg")?.textContent).toBe("no document");
  await show(new Uint8Array());
  expect(errors).toHaveLength(2);
  await act(async () => root.unmount());
});

it("prints the page without the marks, and what is selected stays so", async () => {
  const drawn: unknown[] = [];
  const paper: Partial<Viewer> = {
    ...engine,
    pageSize: async () => info.pageSize,
    picturesSettled: async () => 0,
    renderPage: async (...page: unknown[]) => {
      drawn.push(page[2]);
      throw new Error("drawn");
    },
  };
  vi.mocked(Viewer.create).mockResolvedValue(standIn(paper));
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(new Proxy({}, { get: () => () => {} }) as never);
  const handle = await mountViewer(document.body, {});
  await handle.load(Uint8Array.of(1));
  handle.kernel.bus.emit("fonts:status-changed", "ready"); // which a print waits for
  handle.kernel.bus.emit("sheets:changed", { active: 0, sheets: [{ firstPage: 0, pageCount: 1 }] } as never);
  await handle.kernel.exec("selection.begin", { loc: { surface: 0 }, x: 0, y: 0 });
  await expect(handle.print()).rejects.toThrow("drawn");
  expect(drawn).toEqual([{ marks: false }]);
  expect((await handle.kernel.exec("selection.get")).kind).toBe("object");
  await handle.destroy();
});

it("sheetChange tells each change of the sheet once, whatever changed it", async () => {
  let sheets: SheetInfo[] = [];
  vi.mocked(Viewer.create).mockResolvedValue(standIn({ ...engine, sheetInfo: async () => sheets }));
  const sheet = (name: string) => ({ name, kind: "cells", firstPage: 0, pageCount: 1, maxRow: 1, state: "visible", tabColor: null }) as SheetInfo;
  const handle = await mountViewer(document.body, {});
  const told: number[] = [];
  handle.on("sheetChange", (i) => told.push(i));
  const open = async (names: string[]) => {
    handle.kernel.bus.emit("loader:status-changed", "loading");
    sheets = names.map(sheet);
    handle.kernel.bus.emit("loadComplete", 1);
    await settle();
  };
  await open(["A", "B", "C"]);
  expect(told).toEqual([]);
  handle.dom.stage.querySelectorAll<HTMLElement>(".ps-tab")[1]!.click();
  expect(told).toEqual([1]);
  // As a link or a search does it.
  await handle.kernel.exec("sheets.select", 2);
  await handle.kernel.exec("sheets.select", 2);
  expect(told).toEqual([1, 2]);
  await open(["D", "E"]);
  expect(told).toEqual([1, 2]);
  await handle.destroy();
});
