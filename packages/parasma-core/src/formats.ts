/**
 * formats — exported format knowledge.
 *
 * What this library can open, as data — so file pickers, drag-drop validators
 * and multi-engine dispatch shells stop hardcoding `.docx/.xlsx/...` lists
 * that go stale the day a format lands. `sniffKind` is the same bytes-level
 * classification `Viewer.load()` routes on, exported; `UnsupportedFormatError`
 * is the typed rejection a wrapper can throw/branch on, so "not previewable"
 * and "previewable but broken" stop being the same catch-all.
 */
import { strFromU8 } from "fflate";
import { sniffIsCsv } from "./csv";
import type { DocumentKind } from "./index";

// ── the one spelling of the OPC sniff rule ───────────────────────────────────
// Every OOXML format is an OPC package, a ZIP whose entries are its parts
// (ECMA-376 Part 2), so the name of its main part classifies it without
// inflating any entry. `load()` in index.ts routes on the same functions.

/**
 * The names of a ZIP's own entries, from the directory at its end. `null` for
 * a ZIP whose directory cannot be read: cut off, damaged, or not where its end
 * record says.
 *
 * Only the directory says what is an entry. The same names can stand anywhere
 * else in the bytes: a chart's workbook is a package of its own, and one that
 * is stored uncompressed brings its names along.
 */
function entryNames(bytes: Uint8Array): string[] | null {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const u32 = (at: number): number => (at >= 0 && at + 4 <= bytes.length ? view.getUint32(at, true) : 0);
  // The end record is the last 22 bytes, before a comment of 64 KiB at most.
  let end = bytes.length - 22;
  const last = Math.max(0, end - 0xffff);
  while (end >= last && u32(end) !== 0x06054b50) end--;
  if (end < last) return null;
  // A ZIP64 package keeps the place of its directory in a record of its own,
  // and the place of that one just before the end record.
  let at = u32(end + 16);
  if (at === 0xffffffff) at = u32(u32(end - 20 + 8) + 48);
  const names: string[] = [];
  while (u32(at) === 0x02014b50 && at + 46 <= end) {
    const nameEnd = at + 46 + view.getUint16(at + 28, true);
    names.push(strFromU8(bytes.subarray(at + 46, nameEnd), true));
    at = nameEnd + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
  }
  // Read whole, it ends where the end record starts, or the ZIP64 one.
  return at === end || u32(at) === 0x06064b50 ? names : null;
}

/** Whether the package `bytes` has the part `name`. In a damaged one, without
 *  a directory to read, the name may stand anywhere in the bytes: there is
 *  nothing better to go on, and what is wrong with it is the parser's to say. */
function hasPart(bytes: Uint8Array, name: string): boolean {
  if (!sniffIsZip(bytes)) return false;
  return entryNames(bytes)?.includes(name) ?? hasNeedle(bytes, name);
}

function hasNeedle(bytes: Uint8Array, ascii: string): boolean {
  const needle = Array.from(ascii, (c) => c.charCodeAt(0));
  const last = bytes.length - needle.length;
  for (let i = 0; i <= last; i++) {
    let j = 0;
    while (j < needle.length && bytes[i + j] === needle[j]) j++;
    if (j === needle.length) return true;
  }
  return false;
}

/** ZIP magic ("PK") — the OPC container precondition. */
export function sniffIsZip(bytes: Uint8Array): boolean {
  return bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b;
}
/** SpreadsheetML main part present. */
export function sniffIsXlsxBytes(bytes: Uint8Array): boolean {
  return hasPart(bytes, "xl/workbook.xml");
}
/** PresentationML main part present. */
export function sniffIsPptxBytes(bytes: Uint8Array): boolean {
  return hasPart(bytes, "ppt/presentation.xml");
}
/** WordprocessingML main part present. */
export function sniffHasWordPart(bytes: Uint8Array): boolean {
  return hasPart(bytes, "word/document.xml");
}

/** One openable format's metadata. */
export interface SupportedFormat {
  kind: DocumentKind;
  /** Lowercase extensions, dot-less. */
  extensions: readonly string[];
  /** MIME types commonly attached to the format. */
  mimeTypes: readonly string[];
}

/** Everything `Viewer.load()` accepts, as data. */
export const supportedFormats: readonly SupportedFormat[] = [
  {
    kind: "word",
    extensions: ["docx"],
    mimeTypes: ["application/vnd.openxmlformats-officedocument.wordprocessingml.document"],
  },
  {
    kind: "excel",
    extensions: ["xlsx", "csv"],
    mimeTypes: [
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
      "text/csv",
    ],
  },
  {
    kind: "ppt",
    extensions: ["pptx"],
    mimeTypes: ["application/vnd.openxmlformats-officedocument.presentationml.presentation"],
  },
] as const;

/**
 * Classify bytes the way `load()` routes them. `null` = no recognizable
 * signature (not a ZIP with a known main part, not CSV-like) — the caller can
 * reject early with {@link UnsupportedFormatError} instead of feeding the
 * engine bytes it will reject with a parse error.
 *
 * Note the deliberate asymmetry with `load()`: load() falls through unknown
 * ZIPs to the docx parser (which surfaces the real error); sniffKind reports
 * `word` only when the WordprocessingML main part is actually present, so a
 * ZIP that is none of the three reads as `null` here.
 */
export function sniffKind(bytes: Uint8Array): DocumentKind | null {
  if (sniffIsXlsxBytes(bytes)) return "excel";
  if (sniffIsPptxBytes(bytes)) return "ppt";
  if (sniffIsZip(bytes)) return sniffHasWordPart(bytes) ? "word" : null;
  if (sniffIsCsv(bytes)) return "excel";
  return null;
}

/** Typed "exists but not previewable" — routed to an `unsupported` UI state,
 *  distinct from a load/parse `error`. */
export class UnsupportedFormatError extends Error {
  constructor(public readonly fileName?: string) {
    super(fileName ? `${fileName} is not a previewable format` : "not a previewable format");
    this.name = "UnsupportedFormatError";
  }
}
