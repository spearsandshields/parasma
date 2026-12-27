import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Kernel } from "@parasma/headless";
import type { Viewer } from "@parasma/core";
import { attachDom } from "../../snippet/src/attach-dom";
import { createRootScope } from "../../snippet/src/root-scope";
import { SNIPPET_CSS } from "../../snippet/src/snippet-styles.generated";

/**
 * The stage of `@parasma/snippet` with its real styles. It is tested here because the tests
 * of this package have a document, and those of the snippet have none.
 */

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("IntersectionObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(() => vi.unstubAllGlobals());

/** A stage whose kernel says what `say` is given, and does nothing. */
function bootStage() {
  const said = new Map<string, Array<(payload: unknown) => void>>();
  const asked: unknown[][] = [];
  const kernel = {
    exec: async (...command: unknown[]) => void asked.push(command),
    paint: { onPaintIntent: () => () => {} },
    bus: {
      subscribe: (event: string, told: (payload: unknown) => void) => {
        said.set(event, [...(said.get(event) ?? []), told]);
        return () => {};
      },
    },
  } as unknown as Kernel;
  const say = (event: string, payload: unknown) => said.get(event)?.forEach((told) => told(payload));
  const viewer = new Proxy({}, { get: () => () => () => {} }) as Viewer;
  const root = document.createElement("div");
  const dom = attachDom(createRootScope(root), { viewer, kernel });
  const style = document.createElement("style");
  style.textContent = SNIPPET_CSS;
  root.append(style, dom.stage);
  document.body.append(root);
  return { dom, say, asked };
}

it("the picture for loading moves only while a document loads", () => {
  const { dom, say } = bootStage();
  const moving = () =>
    [...dom.stage.querySelectorAll(".ps-skeleton *")]
      .map((e) => getComputedStyle(e))
      .filter((s) => s.animation && s.animationPlayState !== "paused").length;
  expect(moving()).toBe(0);
  say("loader:status-changed", "loading");
  expect(moving()).toBe(2);
  say("loader:status-changed", "ready");
  expect(moving()).toBe(0);
  say("loader:status-changed", "loading");
  say("loader:error", new Error("not a document"));
  expect(moving()).toBe(0);
});

it("a cell of one sheet is no longer the selected one on the pages of another", () => {
  const { dom, say } = bootStage();
  const sheets = [0, 1].map((firstPage) => ({ name: `Sheet${firstPage}`, firstPage, pageCount: 1 }));
  say("grid:mode-changed", { mode: "pages" });
  say("sheets:changed", { active: 0, sheets });
  const cells: unknown[] = [];
  dom.onCellSelect((cell) => cells.push(cell));
  say("sheets:changed", { active: 0, sheets });
  expect(cells).toEqual([]);
  say("sheets:changed", { active: 1, sheets });
  expect(cells).toEqual([null]);
});

it("a match that is on no page is shown in the grid", () => {
  const { say, asked } = bootStage();
  const turns = () => asked.filter(([id]) => id === "grid.setMode");
  const target = { kind: "grid", sheet: 0, cellRef: "Z99", gridX: 1600, gridY: 1960 };
  say("grid:mode-changed", { mode: "pages" });
  say("search:navigate-resolved", { target: { kind: "page", page: 0, x: 0, y: 0 } });
  expect(turns()).toEqual([]);
  say("search:navigate-resolved", { target });
  expect(turns()).toEqual([["grid.setMode", true]]);
  say("grid:mode-changed", { mode: "grid" });
  say("search:navigate-resolved", { target });
  expect(turns()).toHaveLength(1);
});

it("so is a cell that a link leads to and no page has", () => {
  const { dom, say, asked } = bootStage();
  say("grid:mode-changed", { mode: "pages" });
  say("sheets:changed", { active: 0, sheets: [{ name: "A", firstPage: 0, pageCount: 1 }] });
  const sheet = { index: 0, range: { r0: 99, c0: 1, r1: 99, c1: 1 }, gridX: 0, gridY: 1960 };
  const turns = () => asked.filter(([id]) => id === "grid.setMode");
  const link = { kind: "anchor", name: "'A'!A99", page: 0, x: 0, y: 0 } as const;
  dom.follow({ ...link, sheet });
  expect(turns()).toEqual([]);
  dom.follow({ ...link, sheet: { ...sheet, offPages: true } });
  expect(turns()).toEqual([["grid.setMode", true]]);
});
