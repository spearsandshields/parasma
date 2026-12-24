/** The bounds on decoding a document's pictures, over a fake `createImageBitmap`. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ImageRef } from "./engine";
import { decodePictures, pixelsOf } from "./image-decode";

const picture = (relId: string, header: number[], mime = "image/png"): ImageRef => {
  const bytes = new Uint8Array(40);
  bytes.set(header);
  return { relId, mime, bytes };
};
const u16 = (n: number) => [n >> 8, n & 255];
const png = (w: number, h: number, relId = `${w}x${h}`) =>
  picture(relId, [0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, ...u16(w), 0, 0, ...u16(h)]);

describe("pixelsOf", () => {
  it("reads the size of each kind from its header", () => {
    expect(pixelsOf(png(300, 200))).toBe(60_000);
    expect(pixelsOf(picture("gif", [...new TextEncoder().encode("GIF89a"), 44, 1, 200, 0]))).toBe(60_000);
    const bmp = [0x42, 0x4d, 0, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 44, 1, 0, 0, 56, 255, 255, 255];
    expect(pixelsOf(picture("bmp", bmp))).toBe(60_000); // 200 rows from the top: a height of -200
    const jpeg = [0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xff, 0xc4, 0, 3, 0, 0xff, 0xc2, 0, 17, 8, ...u16(200), ...u16(300)];
    expect(pixelsOf(picture("jpeg", jpeg))).toBe(60_000);
    expect(pixelsOf({ ...picture("dib", []), mime: "application/x-emf-dib-rgba", wPx: 300, hPx: 200 })).toBe(60_000);
  });

  it("does not know another kind, or a header that stops short", () => {
    expect(pixelsOf(picture("webp", [...new TextEncoder().encode("RIFF")]))).toBeUndefined();
    expect(pixelsOf(picture("jpeg", [0xff, 0xd8, 0xff, 0xe0, 0xff, 0xff]))).toBeUndefined();
    expect(pixelsOf({ relId: "empty", mime: "image/png", bytes: new Uint8Array() })).toBeUndefined();
  });
});

describe("decodePictures", () => {
  const limits = { picture: 100, document: 250 };
  const kept = new Map<string, number>();
  const failed: string[] = [];
  let inFlight = 0;
  let most = 0;

  beforeEach(() => {
    kept.clear();
    failed.length = 0;
    inFlight = most = 0;
    vi.stubGlobal("Blob", class { constructor(readonly parts: Uint8Array[]) {} });
    // Every picture decodes to a square, one of an unknown size to 81 pixels.
    vi.stubGlobal("createImageBitmap", async (source: { parts?: Uint8Array[]; width?: number }, to?: { resizeWidth: number; resizeHeight: number }) => {
      if (to) return { width: to.resizeWidth, height: to.resizeHeight, close() {} };
      const pixels = pixelsOf({ relId: "", mime: "", bytes: source.parts![0]! }) ?? 81;
      inFlight += pixels;
      most = Math.max(most, inFlight);
      await new Promise((r) => setTimeout(r, 1));
      inFlight -= pixels;
      return { width: Math.sqrt(pixels), height: Math.sqrt(pixels), close() {} };
    });
  });
  afterEach(() => void vi.unstubAllGlobals());

  const run = (refs: ImageRef[], stale = () => false) =>
    decodePictures(
      refs,
      ({ relId }, bitmap) => void kept.set(relId, Math.round(bitmap.width * bitmap.height)),
      ({ relId }) => void failed.push(relId),
      stale,
      limits,
    );

  it("does not decode a picture larger than a canvas, or one that no browser reads", async () => {
    await run([png(101, 1), png(100, 1), { ...png(9, 1, "wmf"), mime: "image/x-wmf" }]);
    expect(failed).toEqual(["101x1", "wmf"]);
    expect([...kept]).toEqual([["100x1", 100]]);
  });

  it("decodes at a time no more than one picture may have", async () => {
    await run([png(60, 1), png(30, 1), png(50, 1), png(20, 1), picture("unknown", [])]);
    expect(kept.size).toBe(5);
    expect(most).toBe(100);
  });

  it("makes the largest smaller when all are more than a document may keep", async () => {
    await run([png(90, 1), png(100, 1), png(10, 1), png(95, 1), picture("unknown", [])]);
    expect(kept.get("10x1")).toBe(10);
    const pixels = [...kept.values()];
    expect(pixels.length).toBe(5);
    expect(pixels.reduce((a, b) => a + b)).toBeLessThanOrEqual(limits.document);
    expect(Math.min(...pixels.filter((n) => n !== 10))).toBeGreaterThan(35);
  });

  it("starts none for a document that is gone", async () => {
    await run([png(5, 1)], () => true);
    expect(kept.size).toBe(0);
  });
});
