/** plugin-notes: when a document says that it has notes, and what a consumer gets of them. */
import { expect, it } from "vitest";
import type { DocumentInfo, SlideNotes } from "@parasma/core";
import { createKernel, loaderPlugin, notesPlugin } from "..";
import type { NotesViewer } from "./ports";

const run = (text: string, link: string | null = null) => ({ text, link }) as SlideNotes["blocks"][0]["para"]["runs"][0];
const notes = (...runs: ReturnType<typeof run>[]): SlideNotes => ({
  text: runs.map((r) => r.text).join(""),
  blocks: [{ kind: "para", para: { runs, alignment: "left", dir: "ltr", list: null, level: 0 } }],
});

/** A kernel over a viewer whose documents have the notes `docs`, one after the other. */
async function booted(...docs: (Record<number, SlideNotes> | null)[]) {
  let doc: Record<number, SlideNotes> | null = null;
  const handlers = new Map<string, (payload: never) => void>();
  const asked: number[] = [];
  const viewer: NotesViewer = {
    hasSlideNotes: async () => doc !== null,
    slideNotes: async (page) => (asked.push(page), doc?.[page] ?? null),
  };
  const loads = {
    load: async (): Promise<DocumentInfo> => {
      doc = docs.shift() ?? null;
      return { pageSize: { widthPx: 1, heightPx: 1 }, documentKind: "ppt" };
    },
    on: (event: string, cb: (payload: never) => void) => (handlers.set(event, cb), () => {}),
  };
  const kernel = createKernel().use(loaderPlugin(loads as never)).use(notesPlugin(viewer));
  await kernel.boot();
  const said: boolean[] = [];
  kernel.bus.subscribe("notes:changed", (e) => said.push(e.available));
  const open = async (): Promise<void> => {
    await kernel.exec("loader.open", new Uint8Array(1));
    handlers.get("loadComplete")?.(1 as never);
    await new Promise((done) => setTimeout(done));
  };
  return { kernel, open, said, asked };
}

it("says that a document has notes once it is laid out, and no longer when another one opens", async () => {
  const { kernel, open, said, asked } = await booted({ 1: notes(run("hello")) }, null);
  await open();
  expect(said.at(-1)).toBe(true);
  expect(await kernel.exec("notes.available")).toBe(true);
  expect(asked).toEqual([]);
  expect((await kernel.exec("notes.of", 1))?.text).toBe("hello");
  expect(await kernel.exec("notes.of", 0)).toBeNull();

  await open();
  expect(said.at(-1)).toBe(false);
  expect(await kernel.exec("notes.of", 1)).toBeNull();
  expect(asked).toEqual([1, 0]);
});

it("gives a link only where it may be followed", async () => {
  const refused = ["url:javascript:alert(1)", "url:file:///etc/passwd", "url:../other.html"];
  const links = ["url:https://a.test/x", "anchor:slide:2", ...refused, null];
  const { kernel, open } = await booted({ 0: notes(...links.map((link) => run("x", link))) });
  await open();
  const got = (await kernel.exec("notes.of", 0))!.blocks[0]!.para.runs.map((r) => r.link);
  expect(got).toEqual(["url:https://a.test/x", "anchor:slide:2", null, null, null, null]);
});
