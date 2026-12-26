/**
 * plugin-notes — the notes that a speaker has for the slides of a presentation.
 *
 * It says whether the document has any, for a control that is only there then, and gives those
 * of one page when they are asked for: they are not read before. It keeps none of them.
 *
 * What may be followed is for {@link readTarget} to say, as with every link: a run whose
 * address is refused has no `link`, so it is a text like the others.
 *
 * Plugin DECIDES; consumer APPLIES: which page shows, and what the notes look like, is the
 * consumer's.
 */
import type { NotesPara, SlideNotes } from "@parasma/core";
import type { NotesViewer } from "./ports";
import type { Plugin } from "../registry";
import type { KernelContext } from "../kernel-context";
import { readTarget } from "./links";

/** Commands OWNED by this plugin, declaration-merged into the open {@link CommandMap}. */
declare module "../commands" {
  interface CommandMap {
    "notes.available": () => boolean;
    "notes.of": (page: number) => Promise<SlideNotes | null>;
  }
}

/** Bus events OWNED by this plugin, declaration-merged into the open {@link BusEventMap}. */
declare module "../bus" {
  interface BusEventMap {
    /**
     * Whether the document has notes: `true` once it is laid out and has some, `false` when
     * another one is opened. Sticky ("latest"), so a control that comes later knows it too.
     */
    "notes:changed": { available: boolean };
  }
}

function checked(para: NotesPara): NotesPara {
  const link = (target: string | null): string | null => {
    const at = target === null ? null : readTarget(target);
    return at && (at.kind === "url" ? `url:${at.href}` : target);
  };
  return { ...para, runs: para.runs.map((run) => ({ ...run, link: link(run.link) })) };
}

export function notesPlugin(viewer: NotesViewer): Plugin {
  const unsubs: Array<() => void> = [];
  let available = false;
  // Counts the documents: an answer about the one before says nothing about this one.
  let current = 0;

  return {
    id: "notes",
    deps: ["loader"],

    initialize(ctx: KernelContext) {
      const set = (on: boolean): void => {
        available = on;
        ctx.bus.emit("notes:changed", { available });
      };
      unsubs.push(
        ctx.bus.subscribe("loadComplete", () => {
          const asked = current;
          void viewer.hasSlideNotes().then((has) => {
            if (has && asked === current) set(true);
          });
        }),
        ctx.bus.subscribe("loader:status-changed", (s) => {
          if (s !== "idle" && s !== "planning" && s !== "loading") return;
          current++;
          set(false);
        }),
        ctx.commands.register("notes.available", () => available),
        ctx.commands.register("notes.of", async (page: number): Promise<SlideNotes | null> => {
          const notes = available ? await viewer.slideNotes(page) : null;
          if (!notes) return null;
          return { ...notes, blocks: notes.blocks.map((block) => ({ ...block, para: checked(block.para) })) };
        }),
      );
    },

    destroy() {
      for (const un of unsubs.splice(0)) un();
    },
  };
}
