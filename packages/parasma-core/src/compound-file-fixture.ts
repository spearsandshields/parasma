/**
 * Compound files for the tests (MS-CFB): a header, a directory, and the tables
 * that lead to it. The streams are empty, for only their names are of interest.
 */
const NONE = 0xffffffff;
const END = 0xfffffffe;

interface Entry {
  name: string;
  /** 1 is a storage, 2 a stream and 5 the root (MS-CFB 2.6.1). */
  type: 1 | 2 | 5;
  left?: number;
  right?: number;
  child?: number;
}

/**
 * A compound file with `streams` in its root, and with those of `embedded` in a
 * storage there. `before` is the number of sectors that stand before the
 * directory: a large file has its directory far behind.
 */
export function compoundFile(
  streams: readonly string[],
  { embedded = [], size = 512, before = 0 }: { embedded?: readonly string[]; size?: 512 | 4096; before?: number } = {},
): Uint8Array {
  const entries: Entry[] = [{ name: "Root Entry", type: 5, child: 1 }];
  const add = (names: readonly string[], type: 1 | 2): void => {
    const first = entries.length;
    const nth = (i: number): number => (i < names.length ? first + i : NONE);
    // The first one has the second to its left and the rest to its right.
    names.forEach((name, i) => {
      entries.push({ name, type, left: i === 0 ? nth(1) : NONE, right: i === 0 ? nth(2) : i === 1 ? NONE : nth(i + 1) });
    });
  };
  add([...streams, ...(embedded.length > 0 ? ["ObjectPool"] : [])], 2);
  if (embedded.length > 0) {
    Object.assign(entries[entries.length - 1]!, { type: 1, child: entries.length });
    add(embedded, 2);
  }

  const perSector = size / 4;
  const directory = Math.ceil((entries.length * 128) / size);
  // The table names every sector, and those of the table too.
  let table = 0;
  let more = 0;
  const count = (): number => before + directory + table + more;
  while (table * perSector < count()) {
    table++;
    more = Math.ceil(Math.max(0, table - 109) / (perSector - 1));
  }
  const bytes = new Uint8Array((1 + count()) * size);
  const view = new DataView(bytes.buffer);
  const start = (sector: number): number => (sector + 1) * size;
  const u32 = (at: number, value: number): void => view.setUint32(at, value, true);

  bytes.set([0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1]);
  view.setUint16(24, 0x3e, true);
  view.setUint16(26, size === 512 ? 3 : 4, true);
  view.setUint16(28, 0xfffe, true);
  view.setUint16(30, Math.log2(size), true);
  view.setUint16(32, 6, true);
  if (size === 4096) u32(40, directory);
  u32(44, table);
  u32(48, before);
  u32(56, 4096);
  u32(60, END);
  const firstTable = before + directory;
  const firstMore = firstTable + table;
  u32(68, more > 0 ? firstMore : END);
  u32(72, more);
  for (let i = 0; i < 109; i++) u32(76 + 4 * i, i < table ? firstTable + i : NONE);
  for (let m = 0; m < more; m++) {
    for (let i = 0; i < perSector - 1; i++) {
      const nth = 109 + m * (perSector - 1) + i;
      u32(start(firstMore + m) + 4 * i, nth < table ? firstTable + nth : NONE);
    }
    u32(start(firstMore + m) + size - 4, m + 1 < more ? firstMore + m + 1 : END);
  }
  for (let sector = 0; sector < table * perSector; sector++) {
    let next = NONE;
    if (sector >= before && sector < firstTable) next = sector + 1 < firstTable ? sector + 1 : END;
    else if (sector >= firstTable && sector < count()) next = sector < firstMore ? 0xfffffffd : 0xfffffffc;
    u32(start(firstTable) + 4 * sector, next);
  }
  entries.forEach(({ name, type, left = NONE, right = NONE, child = NONE }, i) => {
    const at = start(before) + 128 * i;
    [...name].forEach((char, c) => view.setUint16(at + 2 * c, char.charCodeAt(0), true));
    view.setUint16(at + 64, 2 * name.length + 2, true);
    bytes.set([type, 1], at + 66);
    u32(at + 68, left);
    u32(at + 72, right);
    u32(at + 76, child);
    u32(at + 116, type === 1 ? 0 : END);
  });
  return bytes;
}
