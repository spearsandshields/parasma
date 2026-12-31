/**
 * Notes drawer — a right-side slide-in panel, where the comments are too, with the notes that
 * the speaker has for the slide in view. It goes with the reader from slide to slide, and
 * reads the notes only while it is open.
 */
import type { Kernel, LinkDecision } from "@parasma/headless";
import type { FragRun, NotesPara, SlideNotes } from "@parasma/core";
import { el } from "../dom";
import { icon } from "./icons";

/**
 * @advanced Tier-C seam (`@parasma/snippet/chrome`). Wired by mount.ts as:
 * `{ kernel, follow: (link) => dom.follow(link) }`.
 */
export interface NotesPanelDeps {
  kernel: Kernel;
  /** Follow a link that was clicked in the notes. */
  follow(link: LinkDecision): void;
}

export interface NotesPanelHandle {
  root: HTMLElement;
  open(): void;
  close(): void;
  toggle(): void;
  /** Notify when the document turns out to have notes, or no longer has (for a button). */
  onAvailableChange(cb: (available: boolean) => void): void;
  /** Notify when the drawer has opened or closed, which it does by itself too. */
  onOpenChange(cb: (open: boolean) => void): void;
  destroy(): void;
}

/** How many paragraphs are made at once. */
const PARAGRAPHS = 200;

export function createNotesPanel(deps: NotesPanelDeps): NotesPanelHandle {
  const { kernel } = deps;

  const slideEl = el("span", {}, []);
  const closeBtn = el("button", { class: "ps-btn ps-btn--ps-icon", "aria-label": "close notes" }, [icon("x")]);
  const head = el("div", { class: "ps-notes-head" }, [el("span", {}, ["Notes · ", slideEl]), closeBtn]);
  // In the order of Tab, so that the arrow keys scroll it.
  const text = el("div", { class: "ps-notes-text", tabindex: "0", role: "region", "aria-label": "Notes of the slide" });
  const root = el("div", { class: "ps-notes", role: "complementary", "aria-label": "Speaker notes" }, [head, text]);

  let available = false;
  let availableCb: ((available: boolean) => void) | null = null;
  let openCb: ((open: boolean) => void) | null = null;
  // The slide in view, and the one whose notes are there.
  let inView = 0;
  let shown: number | null = null;
  let isReading = false;
  // Counts the documents: notes of the one before can still be on their way.
  let current = 0;

  const isOpen = (): boolean => root.getAttribute("data-open") === "1";
  function setOpen(on: boolean): void {
    if (isOpen() === on) return;
    if (on) root.setAttribute("data-open", "1");
    else root.removeAttribute("data-open");
    openCb?.(on);
    void follow();
  }

  /** Show the notes of the slide in view. One is read at a time, and a slide that was passed
   *  meanwhile is not read at all. */
  async function follow(): Promise<void> {
    if (isReading) return;
    isReading = true;
    try {
      while (available && isOpen() && shown !== inView) {
        const [slide, asked] = [inView, current];
        const notes = await kernel.exec("notes.of", slide);
        if (slide === inView && asked === current) show(slide, notes ?? null);
      }
    } finally {
      isReading = false;
    }
  }

  function show(slide: number, notes: SlideNotes | null): void {
    shown = slide;
    slideEl.textContent = `Slide ${slide + 1}`;
    text.scrollTop = 0;
    text.replaceChildren();
    if (notes) addParagraphs(notes.blocks.map((block) => block.para));
    else text.append(el("div", { class: "ps-notes-none" }, ["This slide has no notes."]));
  }

  function clear(): void {
    current++;
    [inView, shown] = [0, null];
    slideEl.textContent = "";
    text.replaceChildren();
  }

  /** Make the first of `paras`, and a button for the rest. */
  function addParagraphs(paras: NotesPara[]): void {
    for (const para of paras.slice(0, PARAGRAPHS)) text.append(paragraph(para));
    const rest = paras.slice(PARAGRAPHS);
    if (rest.length === 0) return;
    const more = el("button", { class: "ps-btn", type: "button" }, ["Show more"]);
    more.addEventListener("click", () => {
      more.remove();
      addParagraphs(rest);
      // The button that had the focus is gone.
      text.focus({ preventScroll: true });
    });
    text.append(more);
  }

  function paragraph({ runs, list, level }: NotesPara): HTMLElement {
    const words = runs.length > 0 ? runs.map(run) : [el("br")];
    const mark = list ? [el("span", { class: "ps-notes-mark" }, [`${list.marker} `])] : [];
    // Not a `p`: a copy of several would have an empty line after each.
    const line = el("div", { class: "ps-notes-line", dir: "auto" }, [...mark, ...words]);
    line.toggleAttribute("data-list", list !== null);
    line.style.setProperty("--ps-level", String(level));
    return line;
  }

  /** The letters of `run` are only ever a text node. */
  function run({ text, bold, italic, underline, link }: FragRun): Node | string {
    let node: Node | string = text;
    if (underline !== "none" && link === null) node = el("u", {}, [node]);
    if (italic) node = el("i", {}, [node]);
    if (bold) node = el("b", {}, [node]);
    return link === null ? node : anchor(link, node);
  }

  /** The link `target`, which the plugin has checked. A click goes the way of one on a slide,
   *  so that an app hears of it first. */
  function anchor(target: string, inner: Node | string): HTMLElement {
    const isAddress = target.startsWith("url:");
    const attrs: Record<string, string> = isAddress ? { href: target.slice(4), rel: "noopener noreferrer" } : { role: "link", tabindex: "0" };
    const a = el("a", attrs, [inner]);
    const go = (ev: Event): void => {
      ev.preventDefault();
      void kernel.exec("links.resolve", target).then((link) => deps.follow(link ?? null));
    };
    a.addEventListener("click", go);
    a.addEventListener("auxclick", (ev) => {
      if (ev.button === 1) go(ev);
    });
    if (!isAddress) {
      a.addEventListener("keydown", (ev) => {
        if (ev.key === "Enter") go(ev);
      });
    }
    return a;
  }

  closeBtn.addEventListener("click", () => setOpen(false));

  const unsubs = [
    kernel.bus.subscribe("viewport:page-changed", ({ index }) => {
      inView = index;
      void follow();
    }),
    kernel.bus.subscribe("notes:changed", (e) => {
      available = e.available;
      if (!available) {
        setOpen(false);
        clear();
      }
      availableCb?.(available);
    }),
  ];

  return {
    root,
    open: () => setOpen(true),
    close: () => setOpen(false),
    toggle: () => setOpen(!isOpen()),
    onAvailableChange(cb) {
      availableCb = cb;
    },
    onOpenChange(cb) {
      openCb = cb;
    },
    destroy() {
      for (const un of unsubs) un();
    },
  };
}
