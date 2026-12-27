import { describe, expect, it } from "vitest";
import { copiedText } from "./copied-text";

describe("what the toolbar says of a copy", () => {
  it("counts the letters of a text, and names a picture or a chart", () => {
    expect(copiedText({ kind: "wml-text", mimes: ["text/plain", "text/html"], charCount: 12 })).toBe("Copied 12 chars");
    for (const kind of ["wml-object-image", "sml-object-image", "pml-object-image"]) {
      expect(copiedText({ kind, mimes: ["image/png", "text/html"], charCount: 0 })).toBe("Copied the picture");
    }
    const chart = { kind: "sml-object-chart", charCount: 30 };
    expect(copiedText({ ...chart, mimes: ["image/png", "text/html", "text/plain"] })).toBe("Copied the chart");
    expect(copiedText({ ...chart, mimes: ["text/html", "text/plain"] })).toBe("Copied the numbers of the chart");
  });
});
