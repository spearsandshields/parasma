/**
 * formats — exported format knowledge.
 *
 * What this library can open, as data — so file pickers, drag-drop validators
 * and multi-engine dispatch shells stop hardcoding `.docx/.xlsx/...` lists
 * that go stale the day a format lands. `sniffKind` is the same bytes-level
 * classification `Viewer.load()` routes on, exported; `UnsupportedFormatError`
 * is the typed rejection a wrapper can throw/branch on, so "not previewable"
 * and "previewable but broken" stop being the same catch-all. Its `reason`
 * says why: a file with a password is whole, and so is an old binary one.
 */
import { strFromU8 } from "fflate";
import { sniffIsCsv } from "./csv";
import type { DocumentKind } from "./index";

// ── the one spelling of the OPC sniff rule ───────────────────────────────────
// Every OOXML format is an OPC package, a ZIP whose entries are its parts
// (ECMA-376 Part 2), so the names of its parts classify it without inflating
// any entry. `load()` in index.ts routes on the same function.

/**
 * The names of a ZIP's own entries, from the directory at its end, in lower
 * case: part names are compared without regard to it. A backslash in one,
 * which some programs write and the standard does not allow, is a slash here,
 * and a slash at the start, which only a part name has, is left out, as the
 * parser reads them. `null` for a ZIP whose directory cannot be read: cut
 * off, damaged, or not where its end record says.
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
    names.push(strFromU8(bytes.subarray(at + 46, nameEnd), true).replaceAll("\\", "/").replace(/^\//, "").toLowerCase());
    at = nameEnd + view.getUint16(at + 30, true) + view.getUint16(at + 32, true);
  }
  // Read whole, it ends where the end record starts, or the ZIP64 one.
  return at === end || u32(at) === 0x06064b50 ? names : null;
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
function sniffIsZip(bytes: Uint8Array): boolean {
  return bytes.length >= 4 && bytes[0] === 0x50 && bytes[1] === 0x4b;
}

/** The folder each format's producers keep its parts in, and the name they
 *  give the main one. */
const PACKAGES: readonly { kind: DocumentKind; folder: string; main: string }[] = [
  { kind: "excel", folder: "xl/", main: "workbook.xml" },
  { kind: "ppt", folder: "ppt/", main: "presentation.xml" },
  { kind: "word", folder: "word/", main: "document.xml" },
];

/**
 * The format of an Office package, `null` for anything else.
 *
 * The main part's usual name decides. But that name is free: the package's
 * relationships say which part it is (ECMA-376 Part 2, §9.3), and those are
 * compressed as a rule. So where no part has a usual name, the folder the
 * parts stand in decides, if they stand in that of one format only.
 * Declared: that folder is every producer's habit and no rule either, so a
 * package that keeps its parts elsewhere reads as `null`.
 *
 * In a damaged ZIP, without a directory to read, the usual name may stand
 * anywhere in the bytes: there is nothing better to go on, and what is wrong
 * with the file is the parser's to say.
 */
export function sniffPackageKind(bytes: Uint8Array): DocumentKind | null {
  if (!sniffIsZip(bytes)) return null;
  const names = entryNames(bytes);
  const known = PACKAGES.find(({ folder, main }) => names?.includes(folder + main) ?? hasNeedle(bytes, folder + main));
  if (known) return known.kind;
  // Every package has this entry (Part 2); a ZIP of any other files does not.
  if (!names?.includes("[content_types].xml")) return null;
  const [used, another] = PACKAGES.filter(({ folder }) => names.some((name) => name.startsWith(folder)));
  return used && !another ? used.kind : null;
}

// ── compound files ───────────────────────────────────────────────────────────

/** Why a file cannot be shown although nothing is wrong with it. */
export type UnsupportedReason =
  /** An Office file that opens with a password only. */
  | "password-protected"
  /** An Office file that opens only for the people it was given to. */
  | "rights-managed"
  /** A binary Word, Excel or PowerPoint file: .doc, .xls or .ppt. */
  | "legacy-binary"
  /** In no format that the library knows. */
  | "unrecognized";

/** The main stream of each binary format. The one of .xls had the second name before Excel 97. */
const LEGACY_STREAMS = ["worddocument", "workbook", "book", "powerpoint document"];

/**
 * Why a compound file cannot be shown, `null` for bytes that are none.
 *
 * An encrypted OOXML package is no ZIP. It is a stream in a compound file, the
 * container that the binary formats use as well (MS-CFB), and is called
 * `EncryptedPackage` (MS-OFFCRYPTO 2.3.4.4). `EncryptionInfo` beside it is what
 * a password opens it with. A file under rights management (2.2.10) has none.
 *
 * Nothing is decrypted, and a binary file is not looked at any further, so one
 * with a password is `legacy-binary` as the others are.
 */
export function sniffCompoundFile(bytes: Uint8Array): UnsupportedReason | null {
  const streams = rootStreams(bytes);
  if (!streams) return null;
  // Before the binary formats: Word 2007 puts a `WordDocument` beside the
  // package that it encrypts.
  if (streams.has("encryptedpackage")) return streams.has("encryptioninfo") ? "password-protected" : "rights-managed";
  return LEGACY_STREAMS.some((name) => streams.has(name)) ? "legacy-binary" : "unrecognized";
}

/**
 * The names of the streams in the root of a compound file, in lower case, for
 * it compares them so (MS-CFB 2.6.4). `null` for other bytes. Only the root
 * tells what the file is: a document that is embedded in another one has its
 * streams in a storage further down.
 */
function rootStreams(bytes: Uint8Array): Set<string> | null {
  if (![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1].every((b, i) => bytes[i] === b)) return null;
  const streams = new Set<string>();
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const u32 = (at: number): number => (at + 4 <= bytes.length ? view.getUint32(at, true) : 0xffffffff);
  // The header (2.2). A sector has 512 bytes, or 4096 in version 4.
  const shift = u32(30) & 0xffff;
  if (shift !== 9 && shift !== 12) return streams;
  const size = 1 << shift;
  const start = (sector: number): number => (sector + 1) * size;
  // The table of sectors names for each one the next of its chain (2.3). Which
  // sectors the table is in say 109 numbers in the header, and then a chain of
  // sectors of such numbers, each with the place of the next at its end (2.5).
  const perSector = size / 4;
  const next = (sector: number): number => {
    let nth = Math.floor(sector / perSector);
    let numbers = 76;
    if (nth >= 109) {
      nth -= 109;
      numbers = start(u32(68));
      for (; nth >= perSector - 1; nth -= perSector - 1) numbers = start(u32(numbers + size - 4));
    }
    return u32(start(u32(numbers + 4 * nth)) + 4 * (sector % perSector));
  };
  // The directory (2.6): entries of 128 bytes. The root is the first one, and
  // what is in it is a tree of entries. A damaged file can have a loop in both.
  const directory = new Set<number>();
  for (let s = u32(48); start(s) < bytes.length && !directory.has(s); s = next(s)) directory.add(s);
  const sectors = [...directory];
  const entry = (id: number): number => start(sectors[Math.floor((id * 128) / size)]!) + ((id * 128) % size);
  const seen = new Set<number>();
  const todo = sectors.length > 0 ? [u32(entry(0) + 76)] : [];
  for (let id = todo.pop(); id !== undefined; id = todo.pop()) {
    if (id >= (sectors.length * size) / 128 || seen.has(id)) continue;
    seen.add(id);
    const at = entry(id);
    // The name is UTF-16, and the length of it in bytes counts a zero at its end.
    const name = bytes.subarray(at, at + Math.min(64, u32(at + 64) & 0xffff) - 2);
    if (bytes[at + 66] === 2) streams.add(new TextDecoder("utf-16le").decode(name).toLowerCase());
    todo.push(u32(at + 68), u32(at + 72));
  }
  return streams;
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
 * signature (not an Office package, not CSV-like) — the caller can
 * reject early with {@link UnsupportedFormatError} instead of feeding the
 * engine bytes it will reject with a parse error.
 *
 * Note the deliberate asymmetry with `load()`: load() falls through unknown
 * ZIPs to the docx parser (which surfaces the real error); sniffKind reports
 * `word` only for a package that looks like a document, so a ZIP that is none
 * of the three reads as `null` here.
 */
export function sniffKind(bytes: Uint8Array): DocumentKind | null {
  return sniffPackageKind(bytes) ?? (sniffIsCsv(bytes) ? "excel" : null);
}

/** Typed "exists but not previewable" — routed to an `unsupported` UI state,
 *  distinct from a load/parse `error`. The message is for a reader; an app
 *  branches on `reason`. */
export class UnsupportedFormatError extends Error {
  constructor(
    public readonly fileName?: string,
    public readonly reason: UnsupportedReason = "unrecognized",
  ) {
    const file = fileName || "This file";
    super(
      {
        "password-protected": `${file} is protected with a password, so it cannot be shown`,
        "rights-managed": `${file} is protected by rights management, so it cannot be shown`,
        "legacy-binary": `${file} is in the old binary format of Office (.doc, .xls, .ppt), which cannot be shown`,
        unrecognized: fileName ? `${fileName} is not a previewable format` : "not a previewable format",
      }[reason],
    );
    this.name = "UnsupportedFormatError";
  }
}
