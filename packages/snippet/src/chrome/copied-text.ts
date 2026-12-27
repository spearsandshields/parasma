import type { BusEventMap } from "@parasma/headless";

/** What the toolbar says of a copy that is on the clipboard now. */
export function copiedText({ kind, mimes, charCount }: BusEventMap["clipboard:copied"]): string {
  if (kind.endsWith("-object-image")) return "Copied the picture";
  // Without a PNG a copy of a chart has its numbers alone, as in worker mode.
  if (kind.endsWith("-object-chart")) return mimes.includes("image/png") ? "Copied the chart" : "Copied the numbers of the chart";
  return `Copied ${charCount} chars`;
}
