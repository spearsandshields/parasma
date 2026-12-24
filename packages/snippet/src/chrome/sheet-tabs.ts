/**
 * Sheet-tab strip (XLSX). Mono tab names attached to the grid's bottom edge
 * (workspace fusion); the active tab carries the accent TOP edge. Driven off
 * the replayable sheets:changed bus event.
 *
 * WHICH SHEETS: those of `sheetTabs`, so a hidden one only while it is shown.
 *
 * COLOUR: a tab that the workbook gives a colour (§18.3.1.93, "background color of
 * the sheet tab") has it as a strip along its foot, not behind its name: a name
 * stays as readable as the others in either theme, and the accent keeps its edge.
 *
 * ORDER: the strip begins at the first tab and scrolls to the active one. Which tab
 * the author had scrolled to (§18.2.30 `@firstSheet`) is not read.
 *
 * NO VIEW-MODE TOGGLE: the continuous grid IS the spreadsheet in the default
 * chrome — pages are a docx/pptx concept, and the old Grid|Print segment let
 * users wander into a print-layout preview that read as pagination. The kernel
 * capability remains (`grid.setMode` — plugin-grid still owns the mode model),
 * so a headless / tier-C consumer can build a print-preview toggle if their
 * product wants one; the snippet deliberately does not.
 */
import { sheetTabs, type Kernel, type SheetInfo } from "@parasma/headless";
import { el } from "../dom";

/**
 * @advanced Tier-C seam (`@parasma/snippet/chrome`). Wired by mount.ts as:
 * `{ kernel, onSheetChange: (i) => core.emit("sheetChange", i) }`.
 */
export interface SheetTabsDeps {
  kernel: Kernel;
  /** Notify the handle so external `on('sheetChange')` fires. */
  onSheetChange(index: number): void;
}

export interface SheetTabsHandle {
  root: HTMLElement;
  destroy(): void;
}

/** Scroll `row` sideways until `tab` is in it, and nothing else of the page, as
 *  `scrollIntoView` would. */
function scrollIntoRow(row: HTMLElement, tab: HTMLElement): void {
  const [r, t] = [row.getBoundingClientRect(), tab.getBoundingClientRect()];
  if (t.left < r.left) row.scrollLeft -= r.left - t.left;
  else if (t.right > r.right) row.scrollLeft += t.right - r.right;
}

export function createSheetTabs(deps: SheetTabsDeps): SheetTabsHandle {
  const { kernel } = deps;

  const tabsEl = el("div", { class: "ps-tabs", role: "tablist" });

  let renderedSheets: SheetInfo[] | null = null;
  /** The tabs by the place of their sheet in `renderedSheets`. */
  let tabs = new Map<number, HTMLElement>();

  const unsubSheets = kernel.bus.subscribe("sheets:changed", ({ active, sheets }) => {
    if (sheets.length === 0) {
      tabsEl.removeAttribute("data-show");
      tabsEl.innerHTML = "";
      renderedSheets = null;
      return;
    }
    const wanted = sheetTabs(sheets, active);
    // A hidden sheet that comes to be shown, or no longer is, changes the row too.
    if (sheets !== renderedSheets || wanted.length !== tabs.size || !wanted.every((i) => tabs.has(i))) {
      renderedSheets = sheets;
      tabs = new Map();
      tabsEl.innerHTML = "";
      for (const i of wanted) {
        const tab = sheets[i]!;
        const btn = el(
          "button",
          {
            class: "ps-tab",
            role: "tab",
            "aria-selected": "false",
            title: `${tab.name} — ${tab.pageCount} page(s)`,
          },
          [tab.name],
        );
        if (tab.tabColor) btn.style.boxShadow = `inset 0 -3px ${tab.tabColor}`;
        btn.addEventListener("click", () => {
          void kernel.exec("sheets.select", i);
          deps.onSheetChange(i);
        });
        tabsEl.append(btn);
        tabs.set(i, btn);
      }
    }
    // Workspace fusion: a workbook with a SINGLE tab (the CSV norm) hides the tab
    // row entirely — a lone tab adds nothing. Evaluated on EVERY
    // sheets:changed, outside the rebuild guard, so a multi→single switch
    // re-hides even when the rebuild bails.
    if (tabs.size > 1) tabsEl.setAttribute("data-show", "1");
    else tabsEl.removeAttribute("data-show");
    for (const [i, tab] of tabs) tab.setAttribute("aria-selected", i === active ? "true" : "false");
    const shown = tabs.get(active);
    if (shown) scrollIntoRow(tabsEl, shown);
  });

  return {
    root: tabsEl,
    destroy() {
      unsubSheets();
    },
  };
}
