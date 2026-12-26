/**
 * Decoding the pictures of a document within a bound. A decoded picture takes
 * four bytes a pixel, whatever it takes in the file: one of a single colour can
 * have a thousand pixels to a byte, so a small file can ask for more memory than
 * the computer has.
 */
import type { ImageRef } from "./engine";

/** What decoding may take, in pixels. */
export interface PixelLimits {
  /** Those of one picture, and of all that are being decoded at a time. */
  picture: number;
  /** Those of all the pictures that a document keeps. */
  document: number;
}

/**
 * A picture may have what the largest canvas in Chrome has, 16,384 a side: 1 GiB,
 * and ten times the picture of a 25-megapixel camera. One with more is not
 * decoded. All the pictures together may take 2 GiB, as much as the layout may.
 * Office stores the pictures of a page at about 4 megapixels, so that is more than
 * a hundred whole pages of them; past it the largest are made smaller.
 */
const LIMITS: PixelLimits = { picture: 2 ** 28, document: 2 ** 29 };

/** The pixels that the header of a picture names, for the kinds that every browser reads. */
export function pixelsOf({ mime, bytes, wPx, hPx }: ImageRef): number | undefined {
  if (mime === "application/x-emf-dib-rgba" && wPx && hPx) return wPx * hPx;
  if (!bytes || bytes.byteLength < 26) return undefined;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const kind = view.getUint32(0);
  if (kind === 0x89504e47) return view.getUint32(16) * view.getUint32(20); // PNG
  if (kind === 0x47494638) return view.getUint16(6, true) * view.getUint16(8, true); // GIF
  if (kind >>> 16 === 0x424d && view.getUint32(14, true) >= 40) {
    return Math.abs(view.getInt32(18, true) * view.getInt32(22, true)); // BMP
  }
  if (kind >>> 16 !== 0xffd8) return undefined;
  // JPEG: segments, each a marker and a length, up to the one with the frame's size.
  for (let at = 2; at + 9 <= view.byteLength; ) {
    const marker = view.getUint16(at);
    if (marker === 0xffff) at += 1; // a fill byte
    else if (marker < 0xffc0) return undefined;
    else if (marker <= 0xffcf && marker !== 0xffc4 && marker !== 0xffc8 && marker !== 0xffcc) {
      return view.getUint16(at + 5) * view.getUint16(at + 7);
    } else at += 2 + view.getUint16(at + 2);
  }
  return undefined;
}

/** Decode `ref` to `most` pixels or fewer. */
async function decode(ref: ImageRef, most: number): Promise<ImageBitmap> {
  // The pixels of a metafile's bitmap have no container, so a `Blob` of them
  // would not decode; the mime comes only from a build with the wasm `emf` feature.
  const bitmap = await createImageBitmap(
    ref.mime === "application/x-emf-dib-rgba" && ref.wPx && ref.hPx
      ? new ImageData(new Uint8ClampedArray(ref.bytes), ref.wPx, ref.hPx)
      : new Blob([ref.bytes as BlobPart], { type: ref.mime }),
  );
  const { width, height } = bitmap;
  if (!(width * height > most)) return bitmap;
  const side = (px: number) => Math.max(1, Math.floor(px * Math.sqrt(most / (width * height))));
  try {
    return await createImageBitmap(bitmap, { resizeWidth: side(width), resizeHeight: side(height), resizeQuality: "medium" });
  } finally {
    bitmap.close();
  }
}

/**
 * Decode `refs`, each distinct picture, and hand each to `decoded` or `failed` as
 * soon as it is there; resolves when all are. All start at once, as far as the
 * limit of one picture holds them. None starts once `stale` says so.
 */
export async function decodePictures(
  refs: ImageRef[],
  decoded: (ref: ImageRef, bitmap: ImageBitmap) => void,
  failed: (ref: ImageRef, reason: unknown) => void,
  stale: () => boolean,
  limits: PixelLimits = LIMITS,
): Promise<void> {
  const waiting: Array<{ ref: ImageRef; pixels: number | undefined }> = [];
  for (const ref of refs) {
    const pixels = pixelsOf(ref);
    // An engine that is built with the `emf` feature draws these and does not send them.
    if (ref.mime === "image/x-wmf") failed(ref, new Error("no browser reads this kind"));
    else if (pixels !== undefined && pixels > limits.picture) failed(ref, new Error(`${pixels} pixels are too many`));
    else waiting.push({ ref, pixels });
  }
  // Each has an equal share of what is left. Those whose size is not known go
  // first, and the smallest next, so that the larger ones have what they leave.
  waiting.sort((a, b) => (a.pixels ?? 0) - (b.pixels ?? 0));
  let left = limits.document;
  let inFlight = 0;
  const running = new Set<Promise<void>>();
  for (const [i, { ref, pixels }] of waiting.entries()) {
    // One whose size is not known is decoded alone.
    const room = pixels ?? limits.picture;
    while (running.size > 0 && inFlight + room > limits.picture) await Promise.race(running);
    if (stale()) break;
    const share = Math.max(1, left / (waiting.length - i));
    const charged = Math.min(room, share);
    left -= charged;
    inFlight += room;
    let taken = 0;
    const run: Promise<void> = decode(ref, share)
      .then((bitmap) => {
        taken = bitmap.width * bitmap.height || 0;
        decoded(ref, bitmap);
      })
      .catch((reason: unknown) => failed(ref, reason))
      .finally(() => {
        left += charged - taken;
        inFlight -= room;
        running.delete(run);
      });
    running.add(run);
  }
  await Promise.all(running);
}
