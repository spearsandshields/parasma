/**
 * The box with the comments of the cell that the pointer is over, or that a finger has
 * touched. It is a part of the page and not of the canvas, so its text can be scrolled,
 * selected and read out, and it can stand over the edge of the grid.
 *
 * It keeps the rules for content that shows on hover (WCAG 2.2, 1.4.13): Escape puts it
 * away, the pointer can go into it, and it stays until the pointer has left both.
 *
 * Deviation, declared: it does not have the size and the colours that the file has for the
 * box of a note, where a long text can be cut off. It looks like the rest of the viewer and
 * shows all of the text.
 */
import { el } from "../dom";
import type { RootScope } from "../root-scope";
import type { CellHover } from "../types";
import { commentCard } from "./comment-card";

/** How long the pointer can be on its way from the cell to the box. */
const GRACE_MS = 200;
const GAP_PX = 6;
/** The most cards in it: one cell can have thousands of answers. The panel has them all. */
const CARDS = 50;

/**
 * @advanced Tier-C seam (`@parasma/snippet/chrome`). Wired by mount.ts as:
 * `{ scope, stage }`, and shown what `commentHover` tells.
 */
export interface CommentBoxDeps {
  scope: RootScope;
  /** What the box stands in: it is appended there, and does not leave it. */
  stage: HTMLElement;
}

export interface CommentBoxHandle {
  root: HTMLElement;
  show(at: CellHover | null): void;
  destroy(): void;
}

export function createCommentBox({ scope, stage }: CommentBoxDeps): CommentBoxHandle {
  const root = el("div", { class: "ps-comment-box", role: "tooltip" });
  root.hidden = true;
  let hiding = 0;
  let shown = "";
  /** What Escape has put away stays away until the pointer has left the cell. */
  let dismissed = "";

  const keep = (): void => {
    scope.win.clearTimeout(hiding);
    hiding = 0;
  };
  const hide = (): void => {
    keep();
    root.hidden = true;
    shown = "";
  };
  const hideSoon = (): void => {
    keep();
    if (!root.hidden) hiding = scope.win.setTimeout(hide, GRACE_MS);
  };
  const onKey = (ev: KeyboardEvent): void => {
    if (ev.key !== "Escape" || root.hidden) return;
    dismissed = shown;
    hide();
  };
  // A finger that is lifted leaves the box too, and what it has touched stays.
  const onLeave = (ev: PointerEvent): void => {
    if (ev.pointerType !== "touch") hideSoon();
  };
  root.addEventListener("pointerenter", keep);
  root.addEventListener("pointerleave", onLeave);
  scope.win.addEventListener("keydown", onKey);
  stage.append(root);

  /** Right of the cell, else left of it, and never over the edge of the stage. */
  function place(cell: CellHover): void {
    const room = stage.getBoundingClientRect();
    const { offsetWidth: w, offsetHeight: h } = root;
    const left = cell.left - room.left;
    const right = left + cell.width + GAP_PX;
    const x = right + w <= room.width ? right : left - GAP_PX - w;
    root.style.left = `${Math.max(0, Math.min(x, room.width - w))}px`;
    root.style.top = `${Math.max(0, Math.min(cell.top - room.top, room.height - h))}px`;
  }

  return {
    root,
    show(at) {
      const ids = at?.comments.map((c) => c.id).join() ?? "";
      if (ids !== dismissed) dismissed = "";
      if (!at) return hideSoon();
      keep();
      if (ids === shown || ids === dismissed) return;
      shown = ids;
      const more = at.comments.length - CARDS;
      root.replaceChildren(
        ...at.comments.slice(0, CARDS).map((c) => commentCard(c)),
        ...(more > 0 ? [el("div", { class: "ps-card" }, [`${more} more`])] : []),
      );
      root.hidden = false;
      root.scrollTop = 0;
      place(at);
    },
    destroy() {
      hide();
      scope.win.removeEventListener("keydown", onKey);
      root.remove();
    },
  };
}
