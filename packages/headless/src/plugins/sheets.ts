/**
 * plugin-sheets — the Excel SHEET MODEL + active-sheet switching.
 *
 * This plugin OWNS the sheet model (the list from `viewer.sheetInfo()`), the
 * active sheet index, and the DECISIONS: which sheet is active, which have a tab
 * ({@link sheetTabs}) and which pages belong to one. Like
 * plugin-viewport / plugin-zoom it is NOT one of the two XState machines
 * because it has no async lifecycle with cancellation, so it is a
 * lightweight `@xstate/store` slice.
 *
 * BOUNDARY: the plugin holds the DECISION; the DOM is the consumer's.
 * It NEVER touches the DOM. It emits a `sheets:changed` bus event ({ active,
 * sheets }) and the consumer's thin tab renderer applies it — rebuilding the
 * #sheet-tabs buttons, toggling .selected, and applying the PAGED-VIEW page
 * filter (display:none on pages outside the active sheet's [firstPage,
 * firstPage+pageCount) run). Sheet filtering is plain show/hide, not a canvas
 * paint, so it needs no paint-intent variant.
 *
 * THE FIRST SHEET: a workbook opens on the one that `loader:loaded` names
 * (`activeSheet`, §18.2.30), before the sheets themselves are known, so that a grid
 * does not show another one first. What the app chose with `sheets.select` stands
 * against it, before the layout is complete too, and so does either when the same
 * document is laid out again (other fonts).
 *
 * BUILD timing: `viewer.sheetInfo()` is only valid POST-LAYOUT (every sheet's
 * pages must be streamed before the per-sheet page runs exist). The ONLY event
 * that guarantees that is the bridged `loadComplete` (runLayout's `.then`) — NOT
 * `loader:loaded`, which fires when `viewer.load()` RESOLVES, and `#doLoadXlsx`
 * returns its DocumentInfo immediately after KICKING OFF streaming layout (it
 * does not await `#layoutPromise`). So the plugin builds on `loadComplete`.
 *
 * No documentKind gate is needed: `viewer.sheetInfo()` returns `[]` for the
 * docx-only wasm build AND for any non-spreadsheet document (core contract), so a
 * word/ppt load yields an empty set ⇒ empty strip. `loader:loaded` can come before
 * `loadComplete` (the streaming engine) or after it (a synchronous fake): either
 * order ends on the same sheet.
 *
 * A doc switch (loader status → idle/planning/loading) resets the slice.
 *
 * deps: ["loader", "viewport"] — loader bridges loadComplete/loader:loaded;
 * viewport owns the per-page model the paged-view filter operates over. Two-phase
 * boot guarantees both initialize() before sheets.initialize().
 */

import type { DocumentInfo, SheetInfo } from "@parasma/core";
import type { SheetsViewer } from "./ports";
import type { Plugin } from "../registry";
import type { KernelContext } from "../kernel-context";
import { createSliceStore, type StoreSlice } from "../store";

/**
 * Commands OWNED by this plugin. Declaration-merged into the open
 * {@link CommandMap} (targeting `../commands`, the barrel-re-exported kernel
 * module → program-wide) so `exec(id, …)` is arg/return type-checked and an
 * undeclared id fails to register. Signatures authored from the handler bodies.
 */
declare module "../commands" {
  interface CommandMap {
    "sheets.list": () => SheetInfo[];
    "sheets.active": () => number;
    "sheets.select": (idx: number) => void;
  }
}

/**
 * Bus events OWNED by this plugin (declared here, not in the kernel's
 * bus.ts). Declaration-merged into the open {@link BusEventMap} so adding a
 * plugin event no longer edits the kernel. The `../bus` path and `../commands`
 * path below both resolve to the same kernel modules the barrel re-exports,
 * so the augmentation is program-wide for every consumer.
 */
declare module "../bus" {
  interface BusEventMap {
    /**
     * Sheet model changed (plugin-sheets). Carries the current sheet set
     * + active index. Emitted on build (loadComplete for an excel doc) and on every
     * `sheets.select`. Sticky ("latest") so a late-attached tab renderer catches the
     * current sheet set / active sheet. `sheets` is empty when the active document
     * is not a spreadsheet, when a doc switch reset just fired, and while a workbook
     * that opens on another than its first sheet is still being laid out: `active` is
     * that sheet already. Hidden sheets are in `sheets`; {@link sheetTabs} says which
     * ones to draw a tab for.
     */
    "sheets:changed": { active: number; sheets: SheetInfo[] };
  }
}

export type { SheetInfo };

/**
 * The sheets that have a tab, by their places in `sheets`: the visible ones, and the
 * `active` one even if it is hidden, for a reader who was taken to it must see where
 * he is. A search of the workbook goes through the same sheets, so that it does not
 * find what no tab leads to.
 */
export function sheetTabs(sheets: readonly Pick<SheetInfo, "state">[], active: number): number[] {
  return [...sheets.keys()].filter((i) => i === active || sheets[i]!.state === "visible");
}

/** The sheets plugin's store-slice state: sheet model + active index. */
export interface SheetsState extends Record<string, unknown> {
  /** The current document's sheets (empty for non-excel / pre-layout). */
  sheets: SheetInfo[];
  /** Active sheet index, clamped to [0, sheets.length) once the sheets are known. */
  active: number;
}

const initialState: SheetsState = { sheets: [], active: 0 };

const clamp = (idx: number, sheets: SheetInfo[]): number =>
  Math.max(0, sheets.length === 0 ? idx : Math.min(idx, sheets.length - 1));

function makeSlice(): StoreSlice<SheetsState> {
  return {
    state: initialState,
    on: {
      setSheets: (s, sheets: SheetInfo[]) => ({ ...s, sheets, active: clamp(s.active, sheets) }),
      select: (s, idx: number) => ({ ...s, active: clamp(idx, s.sheets) }),
      reset: () => ({ ...initialState }),
    },
  };
}

/**
 * The sheets plugin. Construct with the SAME Viewer the consumer renders into
 * (mirrors viewportPlugin(viewer) / cursorPlugin(viewer)) so it can read the live
 * `viewer.sheetInfo()` without a new engine accessor.
 */
export function sheetsPlugin(viewer: SheetsViewer): Plugin {
  const store = createSliceStore(makeSlice());
  const unsubs: Array<() => void> = [];

  const state = (): SheetsState => store.get();
  // Whether the app has said which sheet of this document it wants.
  let chosen = false;

  const emitChanged = (ctx: KernelContext): void => {
    const s = state();
    ctx.bus.emit("sheets:changed", { active: s.active, sheets: s.sheets });
  };

  return {
    id: "sheets",
    deps: ["loader", "viewport"],

    initialize(ctx: KernelContext) {
      unsubs.push(
        // BUILD on loadComplete (the only post-layout seam — see header). No kind
        // gate: viewer.sheetInfo() is [] for non-spreadsheets, so a word/ppt load
        // yields an empty strip.
        ctx.bus.subscribe("loadComplete", () => {
          // viewer.sheetInfo() is a worker-ready async seam; the bus
          // handler can't be async, so await inside a void IIFE (resolves
          // immediately in-process). The setSheets dispatch + sheets:changed
          // emit just land a microtask later — order vs other subscribers is fine.
          void (async () => {
            store.dispatch("setSheets", await viewer.sheetInfo());
            emitChanged(ctx);
          })();
        }),
        ctx.bus.subscribe("loader:loaded", (info) => {
          const { activeSheet = 0 } = info as DocumentInfo;
          if (chosen || activeSheet === state().active) return;
          store.dispatch("select", activeSheet);
          emitChanged(ctx);
        }),
        // Doc switch: a reset to a non-ready status clears the sheet slice, then
        // emits the now-empty set so a stale
        // strip can't outlive the previous document.
        ctx.bus.subscribe("loader:status-changed", (s) => {
          if (s === "idle" || s === "planning" || s === "loading") {
            chosen = false;
            store.dispatch("reset", undefined);
            emitChanged(ctx);
          }
        }),
      );

      // Commands (the plugin surface). The thin tab renderer drives select.
      unsubs.push(
        ctx.commands.register("sheets.list", (): SheetInfo[] => state().sheets),
        ctx.commands.register("sheets.active", (): number => state().active),
        ctx.commands.register("sheets.select", (idx: number) => {
          chosen = true;
          store.dispatch("select", idx);
          // The DECISION (which sheet is active) lives here; the consumer applies
          // the DOM (tab .selected + paged-view page filter) off this event;
          // plugin-grid also reacts (re-setup the grid for the sheet).
          emitChanged(ctx);
        }),
      );
    },

    destroy(_ctx: KernelContext) {
      for (const u of unsubs.splice(0)) u();
      store.dispatch("reset", undefined);
    },
  };
}
