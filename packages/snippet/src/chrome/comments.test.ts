/**
 * What a reader sees of comments beside the canvas (node env, with as much of a DOM as that
 * takes): the box of the cell under the pointer, and the panel.
 */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Comment } from "@parasma/core";
import type { Kernel } from "@parasma/headless";
import type { RootScope } from "../root-scope";
import { createCommentBox } from "./comment-box";
import { createCommentsPanel } from "./comments-panel";

type Listener = (ev: Record<string, unknown>) => void;

class Target {
  listeners = new Map<string, Set<Listener>>();
  addEventListener(type: string, cb: Listener): void {
    this.listeners.set(type, (this.listeners.get(type) ?? new Set()).add(cb));
  }
  removeEventListener(type: string, cb: Listener): void {
    this.listeners.get(type)?.delete(cb);
  }
  fire(type: string, ev: Record<string, unknown> = {}): void {
    for (const cb of [...(this.listeners.get(type) ?? [])]) cb({ preventDefault() {}, ...ev });
  }
}

let focused: El | null = null;

class El extends Target {
  className = "";
  nodes: (El | string)[] = [];
  parent: El | null = null;
  attrs = new Map<string, string>();
  style: Record<string, string> = {};
  hidden = false;
  tabIndex = -1;
  scrollTop = 0;
  offsetWidth = 200;
  offsetHeight = 100;
  box = { left: 0, top: 0, width: 0, height: 0 };
  get children(): El[] {
    return this.nodes.filter((n) => n instanceof El);
  }
  get childElementCount(): number {
    return this.children.length;
  }
  get dataset(): Record<string, string | undefined> {
    return { id: this.attrs.get("data-id") };
  }
  get textContent(): string {
    return this.nodes.map((n) => (typeof n === "string" ? n : n.textContent)).join("");
  }
  set textContent(text: string) {
    this.nodes = [text];
  }
  setAttribute(name: string, value: string): void {
    this.attrs.set(name, value);
  }
  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }
  removeAttribute(name: string): void {
    this.attrs.delete(name);
  }
  toggleAttribute(name: string, on: boolean): void {
    if (on) this.attrs.set(name, "");
    else this.attrs.delete(name);
  }
  append(...nodes: (El | string)[]): void {
    for (const node of nodes) {
      if (node instanceof El) node.parent = this;
      this.nodes.push(node);
    }
  }
  replaceChildren(...nodes: (El | string)[]): void {
    this.nodes = [];
    this.append(...nodes);
  }
  remove(): void {
    if (this.parent) this.parent.nodes = this.parent.nodes.filter((n) => n !== this);
    this.parent = null;
  }
  querySelectorAll(selector: string): El[] {
    const own = this.children.filter((c) => `.${c.className}` === selector);
    return [...own, ...this.children.flatMap((c) => c.querySelectorAll(selector))];
  }
  getBoundingClientRect(): El["box"] {
    return this.box;
  }
  scrollIntoView(): void {}
  focus(): void {
    focused = this;
  }
}

beforeEach(() => {
  vi.useFakeTimers();
  (globalThis as { document?: unknown }).document = { createElement: () => new El(), createTextNode: (text: string) => text };
});
afterEach(() => {
  vi.useRealTimers();
  delete (globalThis as { document?: unknown }).document;
});

const comment = (id: number, more: Partial<Comment> = {}): Comment => ({
  id,
  author: "Ann",
  date: null,
  initials: null,
  text: `text ${id}`,
  page: 0,
  anchorY: 0,
  color: "#123456",
  cell: { sheet: 0, ref: "B2" },
  ...more,
});

/** The text of the part of `card` that has the class `name`. */
const part = (card: El, name: string): string | undefined => card.querySelectorAll(`.${name}`)[0]?.textContent;

// ── The box ──────────────────────────────────────────────────────────────────

/** A box in a stage of 1000 by 600 px that begins at 50, 40 in the window. */
function boxed() {
  const [win, stage] = [Object.assign(new Target(), { setTimeout, clearTimeout }), new El()];
  stage.box = { left: 50, top: 40, width: 1000, height: 600 };
  const box = createCommentBox({ scope: { win } as unknown as RootScope, stage: stage as unknown as HTMLElement });
  const root = box.root as unknown as El;
  const at = (left: number, top: number, ...comments: Comment[]) => box.show({ comments, left, top, width: 60, height: 20 });
  const shows = () => (root.hidden ? null : root.querySelectorAll(".ps-card-body").map((body) => body.textContent));
  return { box, root, stage, win, at, shows };
}

it("shows a text as a text, whatever is in it", () => {
  const { root, at, shows } = boxed();
  const text = `<img src=x onerror="alert(1)"> & <b>bold</b>`;
  at(100, 100, comment(1, { author: "<i>Ann</i>", text }), comment(2, { answers: 1, author: "" }));
  expect(shows()).toEqual([text, "text 2"]);
  const cards = root.querySelectorAll(".ps-card");
  expect(cards.map((card) => part(card, "ps-card-author"))).toEqual(["<i>Ann</i>", "Note"]);
  expect(cards.map((card) => card.getAttribute("data-answer"))).toEqual([null, ""]);
});

it("does not say the name of the author twice", () => {
  const { at, shows } = boxed();
  at(100, 100, comment(1, { text: "Ann:\nis this right?" }));
  expect(shows()).toEqual(["is this right?"]);
  at(100, 100, comment(2, { text: "Annex: closed" }));
  expect(shows()).toEqual(["Annex: closed"]);
});

it("stands beside its cell, and never over the edge", () => {
  const { root, at } = boxed();
  const place = (left: number, top: number) => {
    at(left, top, comment(left * 1000 + top));
    return [root.style.left, root.style.top];
  };
  expect(place(150, 140), "right of it").toEqual(["166px", "100px"]);
  expect(place(950, 140), "left of it, for the right has no room").toEqual(["694px", "100px"]);
  expect(place(150, 600), "as low as there is room").toEqual(["166px", "500px"]);
  expect(place(150, 20), "beside a cell that is partly out of view").toEqual(["166px", "0px"]);
  root.offsetWidth = 900;
  expect(place(450, 140), "no room on either side").toEqual(["0px", "100px"]);
});

it("stays while the pointer goes over to it, and goes when that has left both", () => {
  const { box, root, at, shows } = boxed();
  at(100, 100, comment(1));
  box.show(null);
  vi.advanceTimersByTime(150);
  expect(shows()).toEqual(["text 1"]);
  root.fire("pointerenter");
  vi.advanceTimersByTime(5000);
  expect(shows()).toEqual(["text 1"]);
  root.fire("pointerleave", { pointerType: "touch" });
  vi.advanceTimersByTime(5000);
  expect(shows(), "a finger is lifted after each touch").toEqual(["text 1"]);
  root.fire("pointerleave", { pointerType: "mouse" });
  vi.advanceTimersByTime(250);
  expect(shows()).toBeNull();
});

it("is put away by Escape until the pointer has left the cell", () => {
  const { box, win, at, shows } = boxed();
  at(100, 100, comment(1));
  win.fire("keydown", { key: "a" });
  expect(shows()).toEqual(["text 1"]);
  win.fire("keydown", { key: "Escape" });
  expect(shows()).toBeNull();
  at(100, 100, comment(1));
  expect(shows(), "the pointer moved within the cell").toBeNull();
  at(100, 120, comment(2));
  expect(shows(), "the cell below has another one").toEqual(["text 2"]);
  at(100, 100, comment(1));
  expect(shows()).toEqual(["text 1"]);
  win.fire("keydown", { key: "Escape" });
  box.show(null);
  at(100, 100, comment(1));
  expect(shows()).toEqual(["text 1"]);
});

it("has fifty cards at most, and says how many more there are", () => {
  const { root, at, shows } = boxed();
  at(100, 100, ...Array.from({ length: 100_000 }, (_, id) => comment(id)));
  expect(shows()).toHaveLength(50);
  expect(root.children.at(-1)?.textContent).toBe("99950 more");
});

it("leaves nothing behind", () => {
  const { box, stage, win, at } = boxed();
  at(100, 100, comment(1));
  box.show(null);
  box.destroy();
  expect(stage.children).toEqual([]);
  expect(win.listeners.get("keydown")?.size).toBe(0);
  expect(vi.getTimerCount()).toBe(0);
});

// ── The panel ────────────────────────────────────────────────────────────────

function panelOf(comments: Comment[], sheets = ["One", "Two"]) {
  const subs = new Map<string, Listener>();
  const [exec, revealed] = [vi.fn(async (_id: string, _arg?: unknown) => undefined), [] as number[]];
  const bus = {
    subscribe: (id: string, cb: Listener) => {
      subs.set(id, cb);
      return () => subs.delete(id);
    },
  };
  const panel = createCommentsPanel({ kernel: { exec, bus } as unknown as Kernel, reveal: (c) => revealed.push(c.id) });
  const tell = (more: Record<string, unknown> = {}) => subs.get("comments:changed")?.({ comments, focused: null, ...more });
  subs.get("sheets:changed")?.({ sheets: sheets.map((name) => ({ name })) });
  tell();
  const root = panel.root as unknown as El;
  const cards = () => root.querySelectorAll(".ps-card");
  return { panel, root, cards, exec, revealed, tell };
}

it("makes no cards while it is closed, and then two hundred at a time", () => {
  const { panel, root, cards, tell } = panelOf(Array.from({ length: 450 }, (_, id) => comment(id)));
  expect(panel.count).toBe(450);
  expect(cards()).toHaveLength(0);
  panel.toggle();
  expect(cards()).toHaveLength(200);
  const more = () => root.querySelectorAll(".ps-btn");
  more()[0]!.fire("click");
  expect(cards()).toHaveLength(400);
  expect(focused, "the keyboard goes on with the first new one").toBe(cards()[200]);
  more()[0]!.fire("click");
  expect(cards()).toHaveLength(450);
  expect(more(), "nothing more to show").toEqual([]);
  tell({ comments: [] });
  expect([panel.count, cards().length, root.getAttribute("data-open")]).toEqual([0, 0, null]);
});

it("says at which cell each one is", () => {
  const where = (cards: El[]) => cards.map((card) => part(card, "ps-card-cell"));
  const comments = [comment(1), comment(2, { cell: { sheet: 1, ref: "C3" } }), comment(3, { cell: undefined, author: "" })];
  const two = panelOf(comments);
  two.panel.open();
  expect(where(two.cards())).toEqual(["One!B2", "Two!C3", undefined]);
  expect(part(two.cards()[2]!, "ps-card-author")).toBe("Anonymous");
  const one = panelOf([comment(1)], ["One"]);
  one.panel.open();
  expect(where(one.cards())).toEqual(["B2"]);
});

it("goes to the cell of a card by a click, by Enter and by the space bar", () => {
  const { panel, cards, exec, revealed } = panelOf([comment(7), comment(8)]);
  panel.open();
  const [first, second] = cards() as [El, El];
  expect(first.tabIndex).toBe(0);
  first.fire("click");
  second.fire("keydown", { key: "Enter" });
  first.fire("keydown", { key: " " });
  first.fire("keydown", { key: "Tab" });
  expect(revealed).toEqual([7, 8, 7]);
  expect(exec.mock.calls).toEqual([7, 8, 7].map((id) => ["comments.focus", id]));
});

it("shows the one that is chosen, with cards up to it", () => {
  const { panel, cards, tell } = panelOf(Array.from({ length: 900 }, (_, id) => comment(id + 5)));
  tell({ focused: 505 });
  const chosen = () => cards().flatMap((card, i) => (card.getAttribute("data-focused") === null ? [] : [i]));
  expect(chosen()).toEqual([500]);
  panel.focusCard(6);
  expect(chosen()).toEqual([1]);
  expect(cards()).toHaveLength(700);
});
