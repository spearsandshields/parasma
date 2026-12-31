/**
 * Comments drawer — a right-side slide-in panel with the comments of a Word document or of the
 * slides of a presentation, or the notes and threads of a workbook. Present-only, keeping the
 * working card↔highlight wiring. Driven off the replayable comments:changed bus event.
 * Independent of dev mode. Per-author color from the comment.
 */
import type { Kernel } from "@parasma/headless";
import type { Comment } from "@parasma/core";
import { el } from "../dom";
import { icon } from "./icons";
import { commentCard } from "./comment-card";

/**
 * @advanced Tier-C seam (`@parasma/snippet/chrome`). Wired by mount.ts as:
 * `{ kernel, reveal: (comment) => dom.goToComment(comment) }`.
 */
export interface CommentsPanelDeps {
  kernel: Kernel;
  /** Bring what a clicked comment is about into view (snippet owns the scroll). */
  reveal(comment: Comment): void;
}

export interface CommentsPanelHandle {
  root: HTMLElement;
  open(): void;
  close(): void;
  toggle(): void;
  /** Open the panel + focus a card (the page-canvas highlight click path). */
  focusCard(id: number): void;
  readonly count: number;
  /** Notify when the count changes (toolbar badge / present-only). */
  onCountChange(cb: (n: number) => void): void;
  /**
   * Notify when the drawer's ACTUAL open state changes — the panel closes
   * itself (× button, doc switch, zero comments), so the toolbar button's
   * aria-pressed must follow the panel, not its own click count.
   */
  onOpenChange(cb: (open: boolean) => void): void;
  destroy(): void;
}

/** How many cards are made at once: a workbook can have a hundred thousand notes. */
const CARDS = 200;

export function createCommentsPanel(deps: CommentsPanelDeps): CommentsPanelHandle {
  const { kernel } = deps;

  const countEl = el("span", { class: "ps-badge" }, ["0"]);
  const closeBtn = el("button", { class: "ps-btn ps-btn--ps-icon", "aria-label": "close comments" }, [icon("x")]);
  const head = el("div", { class: "ps-comments-head" }, [
    el("span", {}, ["Comments · ", countEl]),
    closeBtn,
  ]);
  const list = el("div", { class: "ps-comments-list" });
  const root = el("div", { class: "ps-comments", role: "complementary" }, [head, list]);

  let count = 0;
  let countCb: ((n: number) => void) | null = null;
  let openCb: ((open: boolean) => void) | null = null;

  closeBtn.addEventListener("click", () => close());

  const isOpen = (): boolean => root.getAttribute("data-open") === "1";
  function setOpen(on: boolean): void {
    const was = isOpen();
    if (on) root.setAttribute("data-open", "1");
    else root.removeAttribute("data-open");
    if (was !== on) openCb?.(on);
  }
  function open(): void {
    setOpen(true);
    if (list.childElementCount === 0) addCards(CARDS);
  }
  function close(): void {
    setOpen(false);
  }
  function toggle(): void {
    if (isOpen()) close();
    else open();
  }

  let all: Comment[] = [];
  let sheets: readonly { name: string }[] = [];
  const more = el("button", { class: "ps-btn", type: "button" }, ["Show more"]);
  more.addEventListener("click", () => {
    const made = list.childElementCount - 1;
    addCards(made + CARDS);
    // The button that had the focus has moved on.
    (list.children[made] as HTMLElement).focus();
  });

  function setComments(comments: Comment[]): void {
    all = comments;
    list.replaceChildren();
    count = all.length;
    countEl.textContent = String(count);
    countCb?.(count);
    if (count === 0) close();
    else if (isOpen()) addCards(CARDS);
  }

  /** What says where `c` is, if nothing in the document does: its cell, or its slide. */
  function whereIs({ cell, page, anchorX }: Comment): string | undefined {
    if (cell) return [sheets.length > 1 ? sheets[cell.sheet]?.name : "", cell.ref].filter(Boolean).join("!");
    return anchorX === undefined ? undefined : `Slide ${page + 1}`;
  }

  /** Make cards until there are `most` of them. */
  function addCards(most: number): void {
    more.remove();
    for (const c of all.slice(list.childElementCount, most)) {
      const card = commentCard(c, whereIs(c));
      card.tabIndex = 0;
      card.setAttribute("role", "button");
      const choose = (): void => {
        void kernel.exec("comments.focus", c.id);
        deps.reveal(c);
      };
      card.addEventListener("click", choose);
      card.addEventListener("keydown", (ev) => {
        if (ev.key !== "Enter" && ev.key !== " ") return;
        ev.preventDefault();
        choose();
      });
      list.append(card);
    }
    if (list.childElementCount < all.length) list.append(more);
  }

  function focusCard(id: number): void {
    open();
    const place = all.findIndex((c) => c.id === id);
    if (place >= list.querySelectorAll(".ps-card").length) addCards(place + CARDS);
    for (const card of list.querySelectorAll<HTMLElement>(".ps-card")) {
      const on = card.dataset.id === String(id);
      card.toggleAttribute("data-focused", on);
      if (on) card.scrollIntoView({ behavior: "smooth", block: "nearest" });
    }
  }

  const unsubs = [
    kernel.bus.subscribe("sheets:changed", (e) => {
      sheets = e.sheets;
    }),
    kernel.bus.subscribe("comments:changed", ({ comments, focused }) => {
      if (comments !== all) setComments(comments);
      if (focused != null) focusCard(focused);
    }),
  ];

  return {
    root,
    open,
    close,
    toggle,
    focusCard,
    get count() {
      return count;
    },
    onCountChange(cb) {
      countCb = cb;
    },
    onOpenChange(cb) {
      openCb = cb;
    },
    destroy() {
      for (const un of unsubs) un();
    },
  };
}
