<h1 align="center">Parasma</h1>

<p align="center">
  <strong>A Word, Excel and PowerPoint viewer that runs entirely in the browser.</strong><br>
  It opens <code>.docx</code>, <code>.xlsx</code>, <code>.pptx</code> and CSV files with their pages intact. The file is never uploaded.
</p>

<p align="center">
  <a href="https://www.npmjs.com/package/@parasma/snippet"><img src="https://img.shields.io/npm/v/@parasma/snippet.svg" alt="npm version"></a>
  <a href="https://github.com/spearsandshields/parasma/actions/workflows/ci.yml"><img src="https://github.com/spearsandshields/parasma/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License: Apache 2.0"></a>
</p>

<h3 align="center"><a href="https://spearsandshields.github.io/parasma/">Open one of your own files in the demo</a></h3>

<p align="center">
  <img src="docs/images/word.png" alt="A Word document open in the Parasma viewer, with text flowing around a picture, a footnote mark and coloured headings" width="900">
</p>

## What is Parasma?

Parasma is a document viewer component for web applications. You install it from npm and put it on
a page, and your users read Word, Excel and PowerPoint files inside your product.

It is a library, not a service. The usual ways to show an Office file on the web are to embed a
hosted viewer in an iframe, or to convert the file to PDF or HTML on a server. Both send the
document to another machine, and both leave you with a page you don't control. Parasma does the
whole job in the browser.

- **Embedded.** The viewer is an element in your own page: a custom element, a React component or a
  Vue component. It is not an iframe. It takes your styles, raises events and answers to your code.
- **Client-side only.** Parsing, layout and drawing run in WebAssembly on the reader's device. There
  is no conversion server to run and no upload, and you can host every file it needs yourself.
- **A real layout engine.** It does not turn the document into HTML and let the browser reflow it.
  It works out the line and page breaks itself, following ECMA-376, the open standard for these
  formats. The goal is high fidelity: pages laid out as closely to the standard as we can get them.
- **One engine, three formats.** Documents, workbooks and presentations share one API, one toolbar
  and one set of features: text selection, copy, search, zoom, print, comments and themes.
- **Yours to shape.** Restyle it with CSS tokens, add your own toolbar buttons, or take the pages
  alone and build the interface around them.
- **Open source.** Apache 2.0, with no account, key or usage limit.

## Put one on a page

```bash
npm install @parasma/snippet
```

```ts
import "@parasma/snippet";
```

```html
<parasma-viewer src="/files/report.docx" controls style="height: 80vh"></parasma-viewer>
```

That is a working viewer, with a toolbar for pages, zoom, search and printing. It fills its
container, so the container needs a height.

If you already hold the bytes, from a file picker or your own API, hand them over:

```ts
import { mountViewer } from "@parasma/snippet";

const viewer = await mountViewer("#viewer", { controls: true });
await viewer.load(bytes, "budget.xlsx"); // a Uint8Array or ArrayBuffer
```

You need a bundler such as Vite, webpack, Rollup or esbuild. **On Vite**, add
`optimizeDeps: { exclude: ["@parasma/core"] }` to the config, or the dev server will lose track
of the WebAssembly file. Production builds need nothing extra.

## What it shows in each format

<table>
<tr>
<td width="42%" valign="middle">

### Word

Sections and columns, tables that run across pages, text around pictures, footnotes, numbering,
headers, watermarks, equations and comments. Hebrew and Arabic read from the right.

</td>
<td width="58%">
  <img src="docs/images/word-search.png" alt="Searching a Word document that has a table, two columns and a footnote" width="100%">
</td>
</tr>
<tr>
<td valign="middle">

### Excel

Number formats, table styles, conditional formatting, charts, sparklines, pivot tables, frozen
panes and sheet tabs. Only the cells in view are drawn. You can print, and the file's
own page setup is followed.

</td>
<td>
  <img src="docs/images/excel.png" alt="A workbook with data bars, a colour scale and two charts" width="100%">
</td>
</tr>
<tr>
<td valign="middle">

### PowerPoint

Slides with the artwork, colours and fonts of their template. Shapes, tables, charts and
pictures. Speaker notes and comments open beside the slide they belong to.

</td>
<td>
  <img src="docs/images/powerpoint.png" alt="A slide with arrow shapes and a bar chart" width="100%">
</td>
</tr>
</table>

These screenshots are the viewer itself, showing documents that we made up. The goats are fictional.

## React, Vue and everything else

```tsx
import { ParasmaViewer } from "@parasma/react"; // React 19

<ParasmaViewer source={file} onPageChange={setPage} style={{ height: "80vh" }} />
```

```vue
<!-- import { ParasmaViewer } from "@parasma/vue"; Vue 3.3 or later -->
<ParasmaViewer :source="file" v-model:page="page" style="height: 80vh" />
```

Both packages also have `useParasma`, which gives you the page, the zoom, the search results and the
commands, for when you'd rather draw the toolbar yourself. Angular, Svelte, Lit and plain HTML can
use the `<parasma-viewer>` element directly.

| Package | What it is for |
|---|---|
| [`@parasma/snippet`](packages/snippet/README.md) | The viewer. Most applications need only this one. |
| [`@parasma/react`](packages/react/README.md) | The React component and hook. |
| [`@parasma/vue`](packages/vue/README.md) | The Vue component and composable. |
| [`@parasma/headless`](packages/headless/README.md), [`@parasma/core`](packages/parasma-core/README.md) | The parts underneath. They come with the others. |

To make the viewer look like yours, [override its CSS tokens](docs/theming.md). To replace the
interface completely, start from `createHeadlessViewer` in `@parasma/snippet/headless`, which draws
the pages and leaves the buttons to you.

## Before you choose it

It's better to learn these here than in production.

- **It only reads.** There is no editing and no saving.
- **Screen readers can't read the pages.** They are drawn on a canvas, with no text behind them for
  assistive technology. If your readers depend on that, offer the original file as well.
- **Fonts decide a lot.** Word breaks lines using the fonts on the author's computer. When a font
  isn't available we use an open one of the same or similar width, and even a small difference
  can move the end of a page.
- **Old binary files don't open.** `.doc`, `.xls` and `.ppt` are different formats that happen to
  have similar names. The viewer says so instead of failing quietly.
- **Search skips headers and footers.** It covers everything between them, footnotes included.
- **Workbooks aren't recalculated.** You see the results that were saved in the file.
- **The engine is a 2.08 MB download**, compressed, fetched when the first viewer starts.
- **This is version 0.2.** The API may still change between minor versions.
  [The stability contract](docs/stability.md) lists the names that we have promised to keep.

It runs in current versions of Chrome, Edge, Firefox and Safari.

## Privacy

Your documents stay in the browser. Parasma doesn't upload them, and it has no analytics or
telemetry.

It does fetch fonts. By default they come from the jsDelivr CDN, so jsDelivr sees the reader's IP
address and which fonts were asked for. To avoid that, host the font files yourself and set
`fontBaseUrl`. `assetBaseUrl` moves the fonts and the WebAssembly file together.

A document from a stranger is also a program of sorts: it tells the viewer what to do. The engine
runs inside the WebAssembly sandbox, files that inflate past fixed limits are refused, and a worker
that stops responding is ended. [SECURITY.md](SECURITY.md) has the limits and explains how to report a
problem.

## Common questions

**How do I show a `.docx` in a web page without converting it to PDF?**
Use the three lines at the top of this page. There is no conversion step and no server.

**Does it work offline, or behind a firewall?**
Yes, once you host the fonts and the WebAssembly file yourself. See [Privacy](#privacy).

**Will a page look exactly as it does in Word?**
Often very close, and sometimes not. Fonts are the usual reason. If you find a document that breaks
in the wrong place, [open an issue](https://github.com/spearsandshields/parasma/issues) with a small
made-up file that shows it. That is the most useful thing you can send us.

**Can it be used in a commercial product?**
Yes. The license is Apache 2.0.

## How it is built

The engine is written in Rust and compiled to WebAssembly. It parses the file, measures the text,
breaks the lines and pages, and produces a list of drawing instructions for each page. The layers
above it are TypeScript, and each depends only on the ones below it:

```
engine (Rust)        reads the file, lays out the pages, paints them
@parasma/core        loads the engine and the fonts, runs the worker
@parasma/headless    selection, search, zoom, clipboard; no DOM
@parasma/snippet     the viewer you see
@parasma/react, vue  thin adapters over the same state
```

To build it, run the demo or run the tests, see [CONTRIBUTING.md](CONTRIBUTING.md#building-from-source).
What changed in each release is in the [changelog](CHANGELOG.md).

## Credits and license

The file parser is [our fork](https://github.com/spearsandshields/parasma-ooxml) of
[pterror/ooxml](https://github.com/pterror/ooxml). Other components and fonts are credited in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

Parasma is available under the [Apache License 2.0](LICENSE).

It is an independent project, not affiliated with, sponsored by or endorsed by Microsoft. Microsoft,
Word, Excel, PowerPoint and Office are trademarks of the Microsoft group of companies, used here
only to name the file formats and applications that Parasma works with.
