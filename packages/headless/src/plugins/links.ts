/**
 * plugin-links — the SINGLE OWNER of the link/anchor CLICK DECISION.
 *
 * A DOM-free, store-less PURE-DECISION plugin (mirrors plugin-cursor): it holds
 * no slice and never touches the DOM, window, or canvas. Its query command
 * `links.linkAt({page,x,y}) => LinkDecision` maps a CONTENT
 * coordinate to what a click there would activate — an external url, an internal
 * anchor (with its bookmark already resolved to a {page,y} target), or nothing.
 * `links.resolve(target)` does so for a link that is not on a page, such as one in the
 * notes of a slide.
 *
 * Plugin DECIDES; consumer APPLIES. The CONSUMER (e.g. @parasma/snippet) owns the single
 * `click` applier: it maps the click event → page + content-coord (dividing by
 * the zoom scale — see plugin-zoom, same correction as the cursor applier), calls
 * links.linkAt, and applies the decision (window.open for a url, scroll for an
 * anchor) after announcing it on the `linkActivate` EVENT, which a consumer
 * vetoes with `preventDefault()`. It is an event, not a callback option,
 * because a plain-markup `<parasma-viewer>` consumer cannot pass a callback:
 * functions cannot ride HTML attributes.
 *
 * The activation POLICY is the consumer's, not the plugin's. The DEFAULT is to
 * open, which is safe to say only because this plugin refuses anything outside
 * the {http,https,mailto,tel} allowlist below — a refused target is reported as
 * NO LINK, never as a link the consumer must know to block. The plugin stays
 * pure: it would need window/DOM knowledge to activate, which it must not have.
 *
 * The link CURSOR (pointer over a link) is NOT here — that is rule 1 of
 * plugin-cursor (cursor.resolve). plugin-links owns the CLICK; {@link readTarget}
 * is the one rule of what is a link, and both ask it.
 *
 * deps: NONE. The engine knows the kind of its document, and bookmarkPosition is
 * read on demand, so the decision
 * needs no loader cache, no documentKind, and no viewport runtime state. (The
 * content coords the caller passes come from the consumer's content-coord source
 * — the same one the cursor applier uses — not a runtime plugin dependency.)
 */

import { sanitizeHref } from "./flavors/sanitize";
import type { BookmarkPosition, DocLoc } from "@parasma/core";
import type { Plugin } from "../registry";
import type { KernelContext } from "../kernel-context";
import type { LinksViewer } from "./ports";

/**
 * Commands OWNED by this plugin. Declaration-merged into the open
 * {@link CommandMap} (targeting `../commands`, the barrel-re-exported kernel
 * module → program-wide) so `exec(id, …)` is arg/return type-checked and an
 * undeclared id fails to register. Signatures authored from the handler bodies.
 */
declare module "../commands" {
  interface CommandMap {
    "links.linkAt": (q: LinkQuery) => Promise<LinkDecision>;
    "links.resolve": (target: string) => Promise<LinkDecision>;
  }
}

/** Content-coordinate query for `links.linkAt` (layout px, already unscaled). */
export interface LinkQuery {
  /** 0-based page index, or with the scroll offsets the index of a sheet. */
  page: number;
  /** X in layout px within the page (caller divides client offset by zoom scale). */
  x: number;
  /** Y in layout px within the page. */
  y: number;
  /** Both present: the point is one of the view of a sheet's grid, whose content is
   *  scrolled so far (see `DocLoc`). */
  scrollX?: number;
  scrollY?: number;
}

/**
 * The pure decision returned by `links.linkAt` and `links.resolve`:
 *  - a `url` variant carrying the external href, or
 *  - an `anchor` variant carrying the name of the place (a bookmark, `slide:2`,
 *    `'My Sheet'!A1:B2`) + where it is, {page,y} and for cells their `sheet`, or
 *  - `null` for no link (miss, or a dead bookmark that resolves to nothing).
 */
export type LinkDecision =
  | { kind: "url"; href: string }
  | ({ kind: "anchor"; name: string } & BookmarkPosition)
  | null;

/**
 * What the target of a link says (`LinkRect.target`): the address that we would open, or
 * the name of a place in the document. `null` for one that we refuse, which is no link:
 * it has no hand and a click on it does nothing.
 *
 * An address goes THROUGH the same allowlist the clipboard flavor uses
 * ({http,https,mailto,tel}, C0 control chars rejected, scheme-less rejected). An
 * earlier version returned the href RAW while only the clipboard sanitized — so a
 * crafted `javascript:` target, or an External rel carrying a relative target that
 * `window.open` resolves against the HOST's origin, reached the consumer unfiltered.
 */
export function readTarget(
  target: string,
): { kind: "url"; href: string } | { kind: "anchor"; name: string } | null {
  if (target.startsWith("url:")) {
    const href = sanitizeHref(target.slice(4));
    return href ? { kind: "url", href } : null;
  }
  return target.startsWith("anchor:") ? { kind: "anchor", name: target.slice(7) } : null;
}

/** The surface that a query is about, as the engine takes it. */
export const surfaceOf = ({ page, scrollX, scrollY }: LinkQuery): DocLoc => ({
  surface: page,
  ...(scrollX !== undefined && scrollY !== undefined ? { scrollX, scrollY } : {}),
});

/**
 * The links plugin. Construct with the SAME Viewer the consumer renders into
 * (mirrors cursorPlugin(viewer) / viewportPlugin(viewer)) so it can read the live
 * `viewer.linkAt` / `viewer.bookmarkPosition` on demand.
 */
export function linksPlugin(viewer: LinksViewer): Plugin {
  const unsubs: Array<() => void> = [];
  return {
    id: "links",

    initialize(ctx: KernelContext) {
      // The single PURE decision. Async, as the Viewer reads (linkAt, bookmarkPosition)
      // are worker-ready seams; they are awaited here so that a click is one command.
      const resolve = async (target: string): Promise<LinkDecision> => {
        const link = readTarget(target);
        if (link?.kind !== "anchor") return link;

        // Internal link → resolve the place HERE (single place for link-decision
        // logic — the consumer no longer round-trips bookmarkPosition). A dead
        // bookmark (null) is a no-op: we return null rather than an anchor with
        // no target.
        const pos = await viewer.bookmarkPosition(link.name);
        return pos && { ...link, ...pos };
      };
      unsubs.push(
        ctx.commands.register("links.resolve", resolve),
        ctx.commands.register("links.linkAt", async (q: LinkQuery): Promise<LinkDecision> => {
          const target = await viewer.linkAt(surfaceOf(q), q.x, q.y);
          return target === null ? null : resolve(target);
        }),
      );
    },

    destroy(_ctx: KernelContext) {
      for (const u of unsubs.splice(0)) u();
    },
  };
}
