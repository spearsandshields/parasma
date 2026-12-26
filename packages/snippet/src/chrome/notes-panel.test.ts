/** What a reader sees of the speaker notes (node env, with as much of a DOM as that takes). */
import { afterEach, beforeEach, expect, it } from "vitest";
import type { FragRun, NotesPara, SlideNotes } from "@parasma/core";
import type { Kernel, LinkDecision } from "@parasma/headless";
import { El, installDocument, keyboard, removeDocument, type Listener } from "./fake-dom";
import { createNotesPanel } from "./notes-panel";

beforeEach(installDocument);
afterEach(removeDocument);

const run = (text: string, more: Partial<FragRun> = {}): FragRun =>
  ({ text, bold: false, italic: false, underline: "none", link: null, ...more }) as FragRun;
const para = (runs: FragRun[], more: Partial<NotesPara> = {}): NotesPara => ({ runs, alignment: "left", dir: "ltr", list: null, level: 0, ...more });
const notes = (...paras: NotesPara[]): SlideNotes => ({ text: "", blocks: paras.map((p) => ({ kind: "para", para: p })) });
const says = (text: string): SlideNotes => notes(para([run(text)]));

/** The elements `tag` in `at`. */
const of = (tag: string, at: El): El[] => at.children.flatMap((c) => [...(c.tag === tag ? [c] : []), ...of(tag, c)]);

/** A panel beside a deck with the notes `deck` by slide. With `late`, each answer waits. */
function panelOf(deck: Record<number, SlideNotes>, late = false) {
  const subs = new Map<string, Listener>();
  const [asked, waiting, followed] = [[] as number[], [] as (() => void)[], [] as (LinkDecision | string)[]];
  const kernel = {
    exec: async (id: string, arg: never) => {
      if (id === "links.resolve") return `went to ${arg}`;
      asked.push(arg);
      const answer = deck[arg] ?? null;
      if (late) await new Promise<void>((go) => waiting.push(go));
      return answer;
    },
    bus: {
      subscribe: (id: string, cb: Listener) => {
        subs.set(id, cb);
        return () => subs.delete(id);
      },
    },
  };
  const panel = createNotesPanel({ kernel: kernel as unknown as Kernel, follow: (link) => followed.push(link) });
  const root = panel.root as unknown as El;
  const settle = () => new Promise<void>((done) => setTimeout(done));
  const [head, text] = root.children as [El, El];
  return {
    panel,
    root,
    text,
    asked,
    followed,
    subs,
    title: () => head.children[0]!.textContent,
    lines: () => text.children.map((p) => p.textContent),
    available: (on: boolean) => subs.get("notes:changed")!({ available: on }),
    scrollTo: (index: number) => (subs.get("viewport:page-changed")!({ index }), settle()),
    open: () => (panel.open(), settle()),
    answer: () => (waiting.shift()!(), settle()),
  };
}

it("reads nothing while it is closed, and then goes with the reader", async () => {
  const p = panelOf({ 0: says("first"), 2: says("third") });
  p.available(true);
  await p.scrollTo(2);
  expect(p.asked).toEqual([]);
  await p.open();
  expect([p.title(), p.lines()]).toEqual(["Notes · Slide 3", ["third"]]);
  await p.scrollTo(1);
  expect([p.title(), p.lines()]).toEqual(["Notes · Slide 2", ["This slide has no notes."]]);
  p.panel.close();
  await p.scrollTo(0);
  expect(p.asked).toEqual([2, 1]);
  await p.open();
  expect(p.lines()).toEqual(["first"]);
});

it("does not read the slides that were passed while it read", async () => {
  const p = panelOf({ 0: says("first"), 1: says("second"), 9: says("tenth") }, true);
  p.available(true);
  await p.open();
  for (const slide of [1, 2, 3, 9]) await p.scrollTo(slide);
  await p.answer();
  expect(p.lines(), "the reader has left the first").toEqual([]);
  await p.answer();
  expect([p.asked, p.lines()]).toEqual([[0, 9], ["tenth"]]);
});

it("closes when another document opens, and never shows what the one before had", async () => {
  const deck: Record<number, SlideNotes> = { 0: says("old") };
  const p = panelOf(deck, true);
  const told: boolean[] = [];
  p.panel.onOpenChange((open) => told.push(open));
  p.available(true);
  await p.open();
  p.available(false);
  expect([p.root.getAttribute("data-open"), told]).toEqual([null, [true, false]]);
  deck[0] = says("new");
  p.available(true);
  await p.open();
  await p.answer();
  expect(p.lines()).toEqual([]);
  await p.answer();
  expect(p.lines()).toEqual(["new"]);
});

it("shows a text as a text, with its look, its bullets and its levels", async () => {
  const markup = `<img src=x onerror="alert(1)">`;
  const p = panelOf({
    0: notes(
      para([run(markup), run("b", { bold: true }), run("i", { italic: true }), run("u", { underline: "single" })]),
      para([run("item")], { list: { ordered: false, level: 1, marker: "•" }, level: 1 } as Partial<NotesPara>),
      para([]),
    ),
  });
  p.available(true);
  await p.open();
  expect(p.lines()).toEqual([`${markup}biu`, "• item", ""]);
  expect(["b", "i", "u"].map((tag) => of(tag, p.text).map((el) => el.textContent))).toEqual([["b"], ["i"], ["u"]]);
  expect(p.text.children.map((el) => el.getAttribute("data-list"))).toEqual([null, "", null]);
  expect(of("br", p.text), "a line without a text is a line").toHaveLength(1);
});

it("hands a link over instead of following it", async () => {
  const p = panelOf({ 0: notes(para([run("web", { link: "url:https://a.test/" }), run("slide", { link: "anchor:slide:4" })])) });
  p.available(true);
  await p.open();
  const [web, slide] = of("a", p.text) as [El, El];
  expect([web.getAttribute("href"), slide.getAttribute("href")]).toEqual(["https://a.test/", null]);
  let prevented = 0;
  const ev = { preventDefault: () => prevented++ };
  web.fire("click", ev);
  slide.fire("keydown", { key: "Enter", ...ev });
  await p.scrollTo(0);
  expect(p.followed).toEqual(["went to url:https://a.test/", "went to anchor:slide:4"]);
  expect(prevented).toBe(2);
});

it("makes two hundred paragraphs at a time", async () => {
  const p = panelOf({ 0: notes(...Array.from({ length: 450 }, (_, i) => para([run(`line ${i}`)]))) });
  p.available(true);
  await p.open();
  const count = () => p.text.querySelectorAll(".ps-notes-line").length;
  expect(count()).toBe(200);
  of("button", p.text)[0]!.fire("click");
  expect([count(), keyboard.at === p.text]).toEqual([400, true]);
  of("button", p.text)[0]!.fire("click");
  expect([count(), of("button", p.text)]).toEqual([450, []]);
});

it("leaves nothing behind", () => {
  const p = panelOf({});
  p.panel.destroy();
  expect(p.subs.size).toBe(0);
});
