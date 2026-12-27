/**
 * `sniffKind` names a package by its own parts (ECMA-376 Part 2: a part's
 * name is its entry's name in the ZIP directory), not by what is stored inside
 * them. A chart keeps its numbers in a whole workbook of its own, and a
 * producer may store that workbook uncompressed, part names and all.
 */
import { describe, it, expect } from "vitest";
import { strToU8, zipSync } from "fflate";
import { compoundFile } from "./compound-file-fixture";
import { sniffCompoundFile, sniffKind } from "./formats";

const MAIN = { word: "word/document.xml", excel: "xl/workbook.xml", ppt: "ppt/presentation.xml" } as const;
type Kind = keyof typeof MAIN;

/** A package of `kind`, every part stored uncompressed, with `extra` parts
 *  before its main one. */
function pack(kind: Kind, extra: Record<string, Uint8Array> = {}): Uint8Array {
  return zipSync({ "[Content_Types].xml": strToU8("<Types/>"), ...extra, [MAIN[kind]]: strToU8("<main/>") }, { level: 0 });
}

const EMBEDDED = "word/embeddings/Microsoft_Excel_Sheet1.xlsx";
const holding = (kind: Kind, embedded: Kind) => pack(kind, { [EMBEDDED]: pack(embedded) });

describe("sniffKind", () => {
  const kinds = Object.keys(MAIN) as Kind[];

  it.each(kinds)("names a %s package, whatever package is stored inside it", (kind) => {
    expect(sniffKind(pack(kind))).toBe(kind);
    for (const embedded of kinds) expect(sniffKind(holding(kind, embedded)), `holding ${embedded}`).toBe(kind);
  });

  it.each(kinds)("names a %s package by its folder when its main part has another name", (kind) => {
    const folder = MAIN[kind].split("/")[0];
    const other = (extra: Record<string, Uint8Array> = {}) => zipSync({
      "[Content_Types].xml": strToU8("<Types/>"),
      "docProps/app.xml": strToU8("<Properties/>"),
      [`${folder}/trial.xml`]: strToU8("<main/>"),
      ...extra,
    });
    expect(sniffKind(other())).toBe(kind);
    for (const embedded of kinds) {
      expect(sniffKind(other({ [`${folder}/embeddings/inner.bin`]: pack(embedded) })), `holding ${embedded}`).toBe(kind);
    }
    const second = kinds.find((k) => k !== kind)!;
    expect(sniffKind(other({ [`${MAIN[second].split("/")[0]}/styles.xml`]: strToU8("<styles/>") })), "two folders").toBeNull();
    expect(sniffKind(other({ [MAIN[second]]: strToU8("<main/>") })), "a main part known by name goes first").toBe(second);
  });

  // Part 2 compares names without regard to ASCII case. A backslash is no part of a
  // name, but some programs write `xl\workbook.xml`. The slash that a part name begins
  // with is not in the name of its entry.
  it.each(kinds)("names a %s package whatever the case and the slashes of its names", (kind) => {
    for (const main of [MAIN[kind], MAIN[kind].replace(/[^/]*$/, "Trial.xml")]) {
      for (const spelled of [main.replaceAll("/", "\\"), main.toUpperCase(), `/${main}`]) {
        expect(sniffKind(zipSync({ "[content_types].xml": strToU8("<Types/>"), [spelled]: strToU8("<main/>") })), spelled).toBe(kind);
      }
    }
  });

  it("names no ZIP that is not an Office package", () => {
    const types = { "[Content_Types].xml": strToU8("<Types/>") };
    expect(sniffKind(zipSync({ ...types, "3D/model.model": strToU8("<model/>") })), "another kind of package").toBeNull();
    expect(sniffKind(zipSync({ ...types, "my/word/notes.txt": strToU8("notes") })), "a folder further down").toBeNull();
    expect(sniffKind(zipSync({ "word/notes.txt": strToU8("notes") })), "a folder of files").toBeNull();
  });

  it("does not take a part name in a part's text for a part", () => {
    expect(sniffKind(pack("word", { "docProps/custom.xml": strToU8("see xl/workbook.xml") }))).toBe("word");
    expect(sniffKind(zipSync({ "notes.txt": strToU8("word/document.xml") }, { level: 0 }))).toBeNull();
  });

  it("reads the directory behind an archive comment, and one of a ZIP64 package", () => {
    const plain = holding("word", "excel");
    const commented = new Uint8Array([...plain, ...strToU8("a comment")]);
    commented[plain.length - 2] = "a comment".length;
    expect(sniffKind(commented)).toBe("word");
    expect(sniffKind(zip64(plain))).toBe("word");
  });

  it.each(kinds)("still names a %s package whose directory cannot be read", (kind) => {
    const whole = pack(kind);
    const end = whole.length - 22;
    const start = new DataView(whole.buffer).getUint32(end + 16, true);
    const damaged = (at: number) => whole.map((b, i) => (i === at ? b ^ 0xff : b));
    expect(sniffKind(whole.subarray(0, end - 10)), "cut off").toBe(kind);
    expect(sniffKind(damaged(end + 16)), "not where its end record says").toBe(kind);
    const lastEntry = end - 46 - MAIN[kind].length;
    expect(lastEntry).toBeGreaterThan(start);
    expect(sniffKind(damaged(lastEntry)), "broken off before the main part").toBe(kind);
  });

  it("names nothing that is neither a package nor a table of text", () => {
    expect(sniffKind(new Uint8Array())).toBeNull();
    expect(sniffKind(strToU8("PK"))).toBeNull();
    expect(sniffKind(strToU8("plain text"))).toBeNull();
    expect(sniffKind(strToU8("a,b\n1,2"))).toBe("excel");
  });
});

/** An encrypted package is a stream of a compound file, as the documents of the
 *  old binary formats are (MS-OFFCRYPTO 2.3.4, MS-CFB). */
describe("sniffCompoundFile", () => {
  const ENCRYPTED = ["EncryptionInfo", "EncryptedPackage"];

  it.each([
    ["password-protected", ENCRYPTED],
    ["password-protected", ["WordDocument", "EncryptedPackage", "EncryptionInfo"]],
    ["rights-managed", ["EncryptedPackage", "\u0005SummaryInformation"]],
    ["legacy-binary", ["1Table", "WordDocument", "\u0005SummaryInformation", "Data"]],
    ["legacy-binary", ["Workbook"]],
    ["legacy-binary", ["BOOK"]],
    ["legacy-binary", ["Current User", "PowerPoint Document", "Pictures"]],
    ["unrecognized", ["__properties_version1.0"]],
  ])("calls it %s, with the streams %j", (reason, streams) => {
    for (const size of [512, 4096] as const) expect(sniffCompoundFile(compoundFile(streams, { size }))).toBe(reason);
  });

  it("does not take what is embedded in a file for the file", () => {
    expect(sniffCompoundFile(compoundFile(["WordDocument"], { embedded: ENCRYPTED }))).toBe("legacy-binary");
    expect(sniffCompoundFile(compoundFile(["VisioDocument"], { embedded: ["WordDocument"] }))).toBe("unrecognized");
  });

  // The header has the places of the first 109 sectors of the table, which are
  // good for 7.1 MB of the file. The first sector of further ones does for 8.3 MB.
  it.each([14_000, 31_000])("finds the directory behind %i sectors of a large file", (before) => {
    const streams = ["1", "2", "3", "4", "5", "6", ...ENCRYPTED];
    expect(sniffCompoundFile(compoundFile(streams, { before }))).toBe("password-protected");
  });

  it("comes to an end with a damaged file", () => {
    const whole = compoundFile(["1", "2", "3", ...ENCRYPTED]);
    for (let cut = 8; cut < whole.length; cut += 64) expect(sniffCompoundFile(whole.subarray(0, cut))).not.toBeNull();
    for (let at = 8; at < whole.length; at += 4) {
      const damaged = whole.slice();
      damaged.fill(0, at, at + 4);
      expect(sniffCompoundFile(damaged)).not.toBeNull();
    }
  });

  it("leaves other bytes alone", () => {
    for (const bytes of [new Uint8Array(), strToU8("a,b\n1,2"), pack("word"), compoundFile(ENCRYPTED).subarray(0, 7)]) {
      expect(sniffCompoundFile(bytes)).toBeNull();
    }
  });
});

/** `bytes` with its end record deferring to a ZIP64 one, as some producers
 *  write every package. */
function zip64(bytes: Uint8Array): Uint8Array {
  const end = bytes.length - 22;
  const view = new DataView(bytes.buffer, bytes.byteOffset);
  const out = new Uint8Array(bytes.length + 56 + 20);
  out.set(bytes.subarray(0, end));
  out.set(bytes.subarray(end), end + 76);
  const to = new DataView(out.buffer);
  to.setUint32(end, 0x06064b50, true);
  to.setUint32(end + 4, 44, true);
  to.setUint32(end + 24, view.getUint16(end + 8, true), true);
  to.setUint32(end + 32, view.getUint16(end + 10, true), true);
  to.setUint32(end + 40, view.getUint32(end + 12, true), true);
  to.setUint32(end + 48, view.getUint32(end + 16, true), true);
  to.setUint32(end + 56, 0x07064b50, true);
  to.setUint32(end + 64, end, true);
  to.setUint32(end + 72, 1, true);
  to.setUint32(end + 76 + 16, 0xffffffff, true);
  return out;
}
