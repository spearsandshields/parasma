import { describe, it, expect } from "vitest";
import { createPrintPipeline, type PrintPorts } from "./print";

/**
 * Orchestration only (node env, fake ports): ranges, sequential order, the
 * wait for pictures, the canvas-release memory model, exact progress,
 * supersede/cancel. The DOM
 * ports (toBlob, iframe presentation) are thin platform calls exercised by
 * the real-browser smoke, not unit-tested here.
 */

function makePorts(pages = 3, sheet: { first?: number; most?: number } = {}) {
  const calls: string[] = [];
  const canvases: Array<{ width: number; height: number }> = [];
  const progress: Array<[number, number]> = [];
  let presented: Blob[] | null = null;
  let parked: (() => void) | null = null;
  let held: (() => void) | null = null;
  const ports: PrintPorts = {
    pages: () => ({ first: 0, count: pages, ...sheet }),
    pageSize: async (idx) => {
      calls.push(`size:${idx}`);
      return { widthPx: 800 + idx, heightPx: 1000 };
    },
    renderPage: async (idx, canvas) => {
      calls.push(`render:${idx}@${canvas.width}x${canvas.height}`);
      if (held) {
        const tell = held;
        held = null;
        await new Promise<void>((r) => ((parked = r), tell()));
      }
    },
    picturesSettled: async () => 0,
    createCanvas: () => {
      const c = { width: 0, height: 0, getContext: () => null } as unknown as HTMLCanvasElement;
      canvases.push(c as unknown as { width: number; height: number });
      return c;
    },
    rasterize: async (_c, type) => {
      calls.push(`blob:${type}`);
      return new Blob(["x"]);
    },
    present: async (blobs) => {
      calls.push(`present:${blobs.length}`);
      presented = blobs;
    },
    onProgress: (d, t) => progress.push([d, t]),
  };
  return { ports, calls, canvases, progress, presented: () => presented,
    /** Resolves once the next render has begun, which then stands until `release`. */
    holdNextRender: () => new Promise<void>((r) => (held = r)), release: () => parked?.() };
}

describe("print pipeline (orchestration)", () => {
  it("full-document default: sequential order, released canvases, exact progress, one present", async () => {
    const f = makePorts(3);
    await createPrintPipeline(f.ports).print();
    expect(f.calls).toEqual([
      "size:0", "render:0@1600x2000", "blob:image/png",
      "size:1", "render:1@1602x2000", "blob:image/png",
      "size:2", "render:2@1604x2000", "blob:image/png",
      "present:3",
    ]);
    // The memory model: every working canvas backing store released.
    for (const c of f.canvases) expect([c.width, c.height]).toEqual([0, 0]);
    expect(f.progress).toEqual([[0, 3], [1, 3], [2, 3], [3, 3]]);
    expect(f.presented()!.length).toBe(3);
  });

  it("range {from,to} clamps to the document and prints the inclusive slice", async () => {
    const f = makePorts(5);
    await createPrintPipeline(f.ports).print({ from: 2, to: 99, format: "jpeg" });
    expect(f.calls.filter((c) => c.startsWith("size:"))).toEqual([
      "size:1", "size:2", "size:3", "size:4",
    ]);
    expect(f.calls.filter((c) => c.startsWith("blob:"))).toEqual(
      Array(4).fill("blob:image/jpeg"),
    );
    expect(f.progress.at(-1)).toEqual([4, 4]);
  });

  it("the pages of a sheet are counted from its own first one", async () => {
    const f = makePorts(3, { first: 7 });
    await createPrintPipeline(f.ports).print({ from: 2 });
    expect(f.calls.filter((c) => c.startsWith("size:"))).toEqual(["size:8", "size:9"]);
    expect(f.progress).toEqual([[0, 2], [1, 2], [2, 2]]);
  });

  it("a sheet with too many pages rejects before the first one, and prints in parts", async () => {
    const f = makePorts(22_311, { most: 2 });
    await expect(createPrintPipeline(f.ports).print()).rejects.toThrow(/22311 pages are more than the 2/);
    expect([f.calls, f.progress]).toEqual([[], []]);
    await createPrintPipeline(f.ports).print({ from: 22_310 });
    expect(f.calls.at(-1)).toBe("present:2");
  });

  it("a picture that is made only once a page needs it is on the paper", async () => {
    const f = makePorts(3);
    // The second page has such a picture. A canvas is cleared when it gets a size.
    let there = false;
    let asked = false;
    const paper: string[] = [];
    await createPrintPipeline({
      ...f.ports,
      createCanvas: () => {
        let drawn = "";
        return {
          set width(_: number) { drawn = ""; },
          height: 0,
          getContext: () => null,
          draw: (what: string) => void (drawn += what),
          seen: () => drawn,
        } as unknown as HTMLCanvasElement;
      },
      renderPage: async (idx, canvas) => {
        asked ||= idx === 1;
        (canvas as unknown as { draw(what: string): void }).draw(idx !== 1 ? "text " : there ? "text picture " : "text box ");
      },
      picturesSettled: async () => Number((there = asked)),
      rasterize: async (canvas) => {
        paper.push((canvas as unknown as { seen(): string }).seen());
        return new Blob(["x"]);
      },
    }).print();
    expect(paper).toEqual(["text ", "text picture ", "text "]);
  });

  it("supersede: a second print() aborts the first — no present, no further progress", async () => {
    const f = makePorts(3);
    const pipe = createPrintPipeline(f.ports);
    const held = f.holdNextRender(); // park run #1 inside page 0's render
    const first = pipe.print();
    await held;
    const second = pipe.print({ to: 1 }); // supersedes
    f.release(); // run #1 resumes, sees itself superseded, bails
    await first;
    await second;
    // Run #1 presented nothing; run #2 presented its single page.
    expect(f.calls.filter((c) => c.startsWith("present:"))).toEqual(["present:1"]);
  });

  it("cancel() aborts without presenting; empty document rejects", async () => {
    const f = makePorts(2);
    const pipe = createPrintPipeline(f.ports);
    const held = f.holdNextRender();
    const run = pipe.print();
    await held;
    pipe.cancel();
    f.release();
    await run;
    expect(f.calls.some((c) => c.startsWith("present:"))).toBe(false);

    const empty = makePorts(0);
    await expect(createPrintPipeline(empty.ports).print()).rejects.toThrow(/no pages/);
  });
});
