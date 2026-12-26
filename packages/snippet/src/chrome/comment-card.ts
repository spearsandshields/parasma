/** What a comment looks like, in the panel and in the box beside a cell. */
import type { Comment } from "@parasma/core";
import { el } from "../dom";

function fmtDate(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleDateString();
}

/**
 * The card of `c`. `where` says which cell or slide it is at. Its text is only ever a text node.
 *
 * Excel begins a note with the name of its author in bold. The card has the name in its
 * head, so it does not say it again.
 */
export function commentCard(c: Comment, where?: string): HTMLElement {
  const isSaid = c.cell && c.author && c.text.startsWith(`${c.author}:`);
  const text = isSaid ? c.text.slice(c.author.length + 1).trimStart() : c.text;
  const head = [
    el("span", { class: "ps-card-author" }, [c.author || (c.cell ? "Note" : "Anonymous")]),
    ...(where ? [el("span", { class: "ps-card-cell" }, [where])] : []),
    el("span", { class: "ps-card-date" }, [fmtDate(c.date)]),
  ];
  const card = el("div", { class: "ps-card", "data-id": String(c.id), style: `--ps-cc:${c.color}` }, [
    el("div", { class: "ps-card-head" }, head),
    el("div", { class: "ps-card-body" }, [text]),
  ]);
  if (c.answers !== undefined) card.setAttribute("data-answer", "");
  return card;
}
