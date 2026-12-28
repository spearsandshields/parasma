# Changelog

Notable changes to the published packages. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change the API; [docs/stability.md](docs/stability.md) lists the surfaces that
are held stable regardless.

## [Unreleased]

Much more of a file shows now, and many files that did not open do. The short
version is here. [docs/release-details.md](docs/release-details.md) has all of
it, with what still differs from Office.

### Added

- **Word (`.docx`)**: shapes, groups, drawing canvases and the legacy (VML)
  drawings of older files are drawn. So are floating tables, text frames, drop
  caps, form fields, picture bullets and turned text, and text goes on from one
  linked text box to the next.
- **Excel (`.xlsx`)**: table styles, pivot tables, conditional formatting,
  sparklines, shapes, form controls, notes and comments, links and chart
  sheets show. A sheet can be printed, on pages that follow its page setup.
- **PowerPoint (`.pptx`)**: a slide shows what its layout and its master draw,
  and the groups, embedded objects and picture fills that were missing. Speaker
  notes and comments can be read, links work, and hidden slides are marked.
- **Charts, in all three**: titles, data labels, all groups of a chart, second
  axes, trend lines, error bars and data tables.
- **Pictures, in all three**: EMF and WMF pictures are drawn sharp at any zoom,
  and can be copied as a PNG. Recoloured pictures, glows, soft edges,
  reflections and inner shadows show. Every preset shape has the outline of the
  standard.
- **Files that cannot be shown** say why: a password, rights management, an old
  binary format, or damage.
- **For apps, sheets**: `sheetInfo()` says of each sheet whether the workbook
  hides it (`state`), the colour of its tab (`tabColor`) and whether it is a
  sheet of cells or a chart sheet (`kind`). `sheets.list`, `sheets:changed`
  and the `sheets` of the Vue and React adapters say so as well. What a load
  gives has the sheet that the workbook opens on (`activeSheet`). An app that
  draws its own tabs takes those of `sheetTabs()` from `@parasma/headless`:
  the visible sheets, and the active one even if it is hidden. `sheetChange`
  comes for each change of the sheet, also by a link, a search or
  `selectSheet()`. It came for a click on a tab alone. `createSheetTabs()` has
  no `onSheetChange` any more: the viewer tells the event itself.
- **For apps, links**: `linkActivate` comes for a click on a link in
  spreadsheets and presentations too. An `anchor` that leads to cells says
  which ones and where they are (`sheet`), and one that leads to a slide is
  called `slide:2`. In `@parasma/core`, `linkAt()` has the link at a point of
  any document, where `linkRects()` lists those of a Word page, and
  `bookmarkPosition()` finds such places as well. Cells that are on no page,
  as outside the print area, have `offPages`, and a link or a comment that
  leads to them shows them in the grid. `selection.selectCells`
  selects cells by their numbers.
- **For apps, comments**: the new event `commentHover` tells which notes and
  comments the cell under the pointer, or under a tap, has and where that cell
  is. The Vue adapter has it as `@comment-hover`, the React adapter as
  `onCommentHover` and `<parasma-viewer>` as `parasma-comment-hover`.
  `goToComment()` brings the cell or the line of a comment into view. In
  `@parasma/core`, `comments()` has those of a workbook, each with its `cell`,
  and those on slides, with the slide as their `page` and their place on it as
  `anchorX` and `anchorY`. An answer has the comment that it `answers`. The
  command `comments.ofCell` has those of a cell at a point of the grid. The
  box beside the cell is `createCommentBox` of `@parasma/snippet/chrome`.
- **For apps, what readers see now**: the default toolbar has a button for the
  speaker notes of a deck, and the comments panel has the comments of workbooks
  and slides, with their authors. Both were always in the file, but not on the
  screen. `speakerNotes: false` leaves the button out. The notes stay in the
  file, so take them out of a deck that readers should not have them from.
- **For apps, slides**: in `@parasma/core`, `slideNotes()` has the speaker
  notes of a slide, as a text and as paragraphs, `hasSlideNotes()` says
  whether there are any, and `load()` gives the hidden slides as
  `hiddenSlides`. `@parasma/headless` has a `notesPlugin` with the commands
  `notes.of` and `notes.available` and the event `notes:changed`, and
  `links.resolve` for a link in such a text. For an interface of its own, an
  app has the panel as `createNotesPanel` of `@parasma/snippet/chrome`, and
  `follow()` of the DOM binding for its links.
- **For apps, pictures**: `pictureAsShown()` of `@parasma/core` draws a
  picture that its own bytes do not show: an EMF or WMF picture, or one that
  the file gives other colours. A flavor for the clipboard has it as
  `shown()`, and gets the kind `sml-object-image` for a picture on a sheet.
  `picturesSettled()` waits for the pictures that are being decoded or drawn,
  and says how many have come so far. An app that paints a page only once, to
  print or to save it, asks before and after, and paints the page again if the
  number is another one.
- **For apps, loading**: for a file that the viewer cannot show, `load()`
  rejects with an `UnsupportedFormatError`, whose new `reason` is
  `"password-protected"`, `"rights-managed"` or `"legacy-binary"`, and
  `"unrecognized"` for a file in no format that it knows, which a damaged one can
  be too: its `cause` is what the parser said. In `@parasma/core`,
  `sniffCompoundFile()` has the reason without a load. The second argument of
  `load` is the name of the file, which the headers of a sheet can show. The
  command `loader.open` takes it too.

- **For apps, print**: `print()` works for the sheet that shows, where it
  refused workbooks. More than 1,000 pages are printed in parts only, by the
  options `from` and `to`. `renderPage()` with `marks: false` draws a page
  without what is selected and what a search has marked.

### Changed

- A stand-in for the viewer that a test gives to a plugin needs new methods:
  `linkAt()` for `linksPlugin` and `cursorPlugin`, `gridCommentAt()` for
  `commentsPlugin`, and `pictureAsShown()` for `clipboardPlugin`.
- `createCommentsPanel` takes a `reveal` function in place of
  `scrollToAnchor`.
- The `index` of an `ObjectRef` says which one it is where a page shows the
  same picture several times. It was always 0.
- `zoom:changed` says in `fitMode` whether the zoom is a fit, and comes also
  when only that has changed.
- Spreadsheets: a workbook opens on the sheet that it was saved on, not on the
  first one, and stays on its sheet when fonts arrive late. A sheet that the
  author has hidden has no tab, and a search of the whole workbook leaves it
  out. An app can still open it. Hidden sheets stay in the lists of sheets, so
  the numbers of the others do not change. Chart sheets are in these lists
  now, so the sheets after one have higher numbers than before.
- Spreadsheets: the grid and the pages begin at A1, as in Excel. They began at
  the first row and the first column that the file writes. A sheet has another
  number of pages than before, as these follow its page setup. A workbook is
  laid out on at most 500,000 pages.
- Search: the first Enter, or the first click on "next", goes to the first
  match. It went to the second. "Previous" as the first step goes to the last,
  and typing alone does not scroll. `search.next`, and `searchNext()` of the
  Vue and React adapters, do the same.
- An app that reveals matches itself (`searchReveal: "manual"`) gets a `grid`
  target for a match on a sheet that is on no page. It got the top of the
  sheet's first page.
- Search ends at 100,000 matches. The search box then shows a `+` after the
  number, and `search:changed` says `truncated`.
- The WebAssembly engine grows by about 0.19 MB gzipped, to 2.08 MB.

### Fixed

- **Files from other programs** open in many more cases: Strict Open XML, parts
  with unusual names, other text encodings, and files with a damaged or missing
  part.
- **Word**: tables, rows over page breaks, columns, spacing, tabs, footnotes and
  endnotes follow Word more closely, so a document can have another number of
  pages than before. Equations are set by the measures of their math font, and
  Hebrew and Arabic text reads in its right order.
- **Excel**: numbers and dates show as their format asks. Cells have their
  borders, patterns, wrapped, turned and mixed text, and rows and columns their
  sizes. A number too wide for its cell no longer loses digits.
- **PowerPoint**: each slide has the colours and fonts of its own theme, objects
  lie over each other in the right order, and tables and text have their styles.
- **Selection, search, zoom and print**: what is selected is what is
  highlighted and copied, also in tables, columns and notes. A search goes to
  matches on other sheets, a fit stays a fit, and print waits for pictures.
- **Memory**: long documents take much less, 40 and 51 percent less in the two
  that were measured.
- **For apps, errors**: a file that fails to load is told once, by `error` and
  by `parasma-error` of the element. It was told twice where it came from
  `src` or from the explorer, and also when the reader had opened another file
  in the meantime. A file that can be read and then has nothing to show, or
  cannot be laid out, has the status `error` in the Vue and React adapters too.
  It was `ready` there, and a layout that failed was told nowhere.

### Not yet

- Chart labels that take their text from a cell, surface charts, and the newer
  kinds of charts, such as sunburst and waterfall.
- Warped WordArt, and freeform shapes in legacy drawings.
- Search in headers and footers, and in what a slide has from its layout or its
  master, whose links do not work either.
- Sheets that run from right to left: their first column is at the left.
- Month and day names in another language than English, in workbooks.
- The numbers of slide lists in Thai, Hebrew, Arabic, Hindi, East Asian and
  circled forms, which show as 1, 2, 3.
- Some of PowerPoint's built-in table styles, where the deck does not define
  them.
- "Shrink to fit" for the text of shapes in documents and sheets, and tooltips
  of links in sheets.
- A sign on the page for what was left out: a sheet that cannot be read is
  missing without a word, and parts of a page only the console tells of.
- Slicers and timelines in workbooks, and effects on letters.
- Without a worker, a file that is made to do harm can still keep the page busy
  for many seconds.

### Security

- A small file could use up the memory of the browser, and of the whole
  computer, freeze it, or crash the page, when it was opened, searched or
  copied from. What many places in a file refer to is now kept once, and a
  number in a file asks for no more than a page can show. The limits that come
  with it are far beyond what an ordinary file has.
- Every file: elements nested more than 256 deep are left out, and so is an
  equation nested more than 64 deep. A document or a presentation opens with
  at most 8 million elements and 256 MB of XML, and a workbook with at most 40
  million elements of cells, or 8 million others. A larger one does not open,
  and says so.
- Pictures: one of more than 268 megapixels shows as a grey box. Where the
  pictures of a file come to more than 536 megapixels, the largest are shown
  at a lower resolution. All EMF and WMF pictures together take 1 GB at most,
  and where one page alone has more, the last ones are not sharp. A gradient
  has at most 256 colours, and one of a theme 32, as many as a line of a theme
  has dashes.
- Charts: a series has at most 1,048,576 points, one for each row of a sheet,
  and the series of a chart together four times that.
- Documents: one that is too large for the memory shows its first pages, and
  says so, where it could show one page or none. A paragraph has at most
  524,288 words and 4 MB of text, and a document ends with one that is longer.
  A paragraph has at most 256 tab stops, a table shows its first 1,024
  columns, a section with more than 100 columns has one, and text in more than
  64 comments at once is shaded for 64. A list counts in digits, not letters,
  past its 2,600th item, and the text of a number has at most 255 characters.
  A link's address has at most 8,192 characters.
- Spreadsheets: a cell shows, finds and copies its first 32,767 characters,
  the most that Excel lets one hold. One copy takes at most a million cells,
  besides its limits of 50,000 rows and 8 MB, and a row that would go past
  them is left out whole.
- Presentations: a deck shows its first 20,000 slides and 200,000 objects, and
  one that lists the same slide thousands of times shows it blank once 8 MB of
  it were read again. A slide shows the first 262,144 letters of its texts,
  and its layout and its master as many.

## [0.1.3] — 2026-12-07

Rendering fixes, mostly in Word documents. No API changes.

### Fixed

- Documents: a page with right-to-left text no longer fails to draw when
  that text is in a font Parasma loads itself: Arabic marked right-to-left
  with no font of its own, which is drawn in Noto Sans Arabic, and Hebrew in
  some fonts. Such text is now drawn a whole run at a time, so Arabic letters
  join.
- Documents: paragraphs with no named style now take the document's default
  paragraph style (usually Normal), so body text gets the template's font,
  size and spacing. On/off paragraph settings in the document defaults, such
  as widow control, now apply too.
- Documents: text is kerned only where the document asks for it, as Word does,
  and is drawn exactly as it was measured. A kerning value of 0 switches
  kerning off.
- Documents: Word's ligature setting is read, so documents from current Word,
  which turn standard ligatures on, show them ("fi", "fl" joined), and Safari
  now draws their kerning as measured. Without the setting, ligatures stay
  off.
- Documents: text in the Symbol, Wingdings, Wingdings 2, Wingdings 3 and
  Webdings fonts draws the character the font means: check boxes, arrows and
  dingbat bullets instead of letters. Symbol characters inserted with Word's
  symbol command, and non-breaking hyphens, are no longer dropped.
- Documents: text boxes from Word 2010 and later now appear with their text.
  Word writes each one inside a compatibility wrapper that was being skipped,
  so their text was missing from the page. Text boxes that keep their
  paragraphs in a content control, as Word's built-in quote and sidebar boxes
  do, show their text too. Text boxes inside shape groups and drawing canvases
  are not shown yet.
- Documents: text boxes use their own inner margins and vertical alignment
  (top, centre or bottom), and their fill and outline colours, including theme
  colours with Word's lighter and darker variants, transparency, and shapes
  coloured by the theme's shape styles. Text in a shape that is not a
  rectangle shows without a frame until shape outlines are drawn.
- Documents: text inside smart tags, custom XML and direction overrides is no
  longer dropped, and wrappers nested in each other (a hyperlink inside a
  content control, a smart tag inside a tracked insertion) keep their text and
  formatting. Tracked moves draw as insertions and deletions. Table rows and
  cells wrapped in content controls, and tables inside a content control in a
  cell, are laid out. Fonts used only inside such wrappers are now fetched.
- Documents: pictures and text boxes anchored in a table cell and set in
  front of or behind the text are drawn; they were dropped.
- Documents: cover pages and other content kept in a content control now
  show their pictures and charts, use their own fonts, and keep their section
  breaks, and a watermark inside a content control is found.
- Documents: links take their colour and underline from their text's
  formatting, as Word does, instead of always drawing blue and underlined, so
  table of contents entries are no longer blue. Text styled as a hyperlink in
  a document that does not define that style uses Word's built-in look.
- Documents: pictures and shapes marked hidden are no longer drawn.
- Documents: a picture border set in Word (Picture Border) is drawn around
  the picture, in its colour and width, for pictures in the text, floating
  pictures and pictures floating in a table cell. Dashed and double borders
  are drawn as a plain line for now.
- Documents: a picture cropped in Word shows only the part kept by the crop,
  where it used to show the whole picture squeezed into its frame. A picture
  cropped outward ("Fit") shows empty space where the crop reaches past it.
- Presentations and spreadsheets: pictures cropped in PowerPoint or Excel
  show only the part kept by the crop, and a picture border is drawn around
  the picture in its colour and width, as in documents. Dashed and double
  borders are drawn as a plain line for now.
- Documents, presentations and spreadsheets: a picture made see-through with
  Picture Transparency is drawn faded, so what lies behind it shows through,
  where it used to be drawn fully opaque. Its border stays solid.
- Documents, presentations and spreadsheets: a rotated or flipped picture is
  drawn rotated or mirrored, with its border, where it used to be drawn
  upright. Clicking it, its selection highlight and, in documents, the text
  wrapping around it follow the rotated picture.
- Documents, presentations and spreadsheets: a picture cropped to a shape
  (Word's Crop to Shape, and the same setting in PowerPoint and Excel) is
  drawn as that shape, so circular headshots are circles and oval,
  rounded-corner, clipped-corner or hexagonal photos keep their outline. Its
  border follows the shape too, and a rotated one turns with it. Both used to
  be drawn as a plain rectangle. Clicking the picture, its selection
  highlight and the text wrapping around it keep using its rectangle, as
  Word's own selection does. A picture given a hand-drawn (freeform) shape
  still shows as a rectangle.
- Documents, presentations and spreadsheets: a picture, a slide shape or
  connector, or a Word text box given a drop shadow casts it, in the colour,
  the transparency, the distance, the direction and the blur the file asks
  for, where nothing was drawn before. A picture casts the shadow of what you
  can see of it, so a logo on a transparent background casts the shadow of
  the logo rather than of its box, and one cropped to a shape casts the
  shadow of that shape. A shadow follows a rotated object unless the file
  says to hold it still, which is what Word, PowerPoint and Excel write. The
  other picture and shape effects — glow, soft edges, reflection, inner
  shadow, the preset shadows, and a shadow a shape takes from the theme
  rather than setting itself — are still not drawn.
- Documents: a picture, shape or text box positioned against a page margin
  lands in that margin. Word lets an object be placed relative to the left,
  right, top or bottom margin, to the inside or outside margin of a facing
  page, or to the margins as a whole; all of them were being treated as the
  text column the anchor sat in, so margin icons, side bars and page-number
  shapes appeared inside the text and a picture meant for the footer band
  appeared near the top of the page. Each now measures from its own part of
  the page. An object placed against the inside or outside margin, or
  aligned inside or outside, swaps sides between a left-hand and a
  right-hand page, so a margin note stays against the binding across a
  spread. In a multi-column section an object placed against the margins now
  spans the columns instead of being confined to one. Objects anchored to a
  character or a line of text still use the column and the paragraph.
  Mirrored page margins (Word's Mirror Margins) are not applied.
- Documents: a picture or text box anchored in a table cell that also holds a
  nested table is drawn. Such a cell was taking a path that could not see
  floating objects at all, so the logo, signature or stamp on a letterhead or
  form built from nested tables was missing, while the nested table itself
  showed. A floating object that the text does not wrap around — a stamp or
  watermark laid over a cell — now also leaves the cell's text and height
  exactly as they were, so it no longer nudges the text in the cell nor stops
  a tall cell splitting across a page break.
- Documents: a floating picture or text box that the text does not wrap around
  — a logo, stamp or overlay box placed in front of or behind the text — is
  drawn level with the top of the paragraph it is anchored in, as Word draws
  it. Such an object used to be measured from the bottom of that paragraph, so
  it sat a paragraph's height too low, and when the paragraph broke across
  pages it appeared on the page the paragraph ended on rather than the page it
  starts on.
- Documents: a floating picture or text box placed relative to its paragraph
  is measured from the top of the paragraph's space-before and top border, as
  Word measures it, not from its first line of text. One anchored in a heading
  with space above it, or in a paragraph with a top border, no longer sits that
  far too low, and the text that wraps around it moves up with it. When the
  paragraph before has space after it, the object starts where that space ends.
  An object placed relative to a line still measures from the paragraph's
  first line.
- Documents: a floating picture or text box that the text wraps around and
  that is placed relative to its paragraph or line never rises above the top
  of the page's text, as in Word. A negative offset used to lift it into the
  top margin or the header, with the text wrapping around it there. In a
  table cell it stays below the cell's top. An object the text does not wrap
  around, such as a letterhead logo in front of or behind the text, still
  sits where its offset puts it, as does one placed relative to the margins.
- Documents: text in a text box is laid out as in the rest of the document.
  Centred and right-aligned paragraphs, first-line and hanging indents,
  justified lines and contextual spacing are applied, list numbers hang left
  of their text, and the first paragraph keeps its space before at the top of
  the box, as in Word. Tables in a text box are drawn with their borders and
  shading, move with the rest of a vertically centred box, and are found by
  search. Text boxes set not to wrap their text, linked text boxes and
  vertical text are not supported yet.
- Documents: bulleted and numbered paragraphs in headers, footers, footnotes
  and endnotes show their bullet or number and the list's indents. They were
  drawn as plain paragraphs at the margin, and a numbered paragraph in a
  table in a header, footer or note showed a default bullet. Each header,
  footer and note counts its own list items from the start.
- Documents: on a dark page colour, a header or footer that shows the page
  number or page count keeps its automatic white text. It was drawn in the
  default black once the page numbers were filled in.
- Documents: a watermark appears only on the pages whose header holds it. A
  different first page, different even pages and each section's own headers
  now decide which watermark a page shows, so a first page whose header has
  none shows none, and a first-page or even-page header that the document
  does not use no longer lends its watermark to every page. The blank page
  added before a section that starts on an odd or even page, and a page added
  to hold an object placed past the last page, show no header and so no
  watermark. A picture watermark is read from its own header.
- Documents: a text box set in the text of a header, footer, footnote,
  endnote or table cell, or inside another text box, shows its text. It was
  drawn as an empty frame everywhere but in a body paragraph. A page number
  in a footer text box shows each page's own number. A text box nested more
  than one box deep still draws as an empty frame.
- Documents: links in headers and footers can be clicked, and go to the
  address their own header or footer gives. A link there was not clickable,
  and was read against the document body's list of addresses, so it could
  name a different address than the one the document set. Links inside text
  boxes, in the text or floating, can be clicked too.
- Documents: a text box set in a right-to-left paragraph, or one with
  Arabic or Hebrew text, keeps its text when the paragraph wraps around a
  picture or text box, or sits in columns of unequal width. Automatic text in a text box
  set in the text turns white on a dark box fill or a dark page, as it does
  in a floating text box. Search finds the text of a text box inside
  another text box.
- Documents: pictures, charts and text boxes floating in a header or footer
  are drawn, on every page that uses that header or footer. They were laid
  out and never drawn, so letterhead logos, page-number boxes and side bars
  placed in a header or footer were missing. Each is placed as in the body:
  against the page and its margins, against its own paragraph in the header
  or footer, or at its cell in a header's table, whose text now wraps around
  a picture that wraps there. It sits behind or in front of the text as the
  document sets it, its text is found by search, its links can be clicked,
  and a page number in it shows each page's own number. A picture or text
  box floating in a table cell inside a text box is drawn too, anywhere. The
  body's text does not wrap around a header's or footer's floating object
  yet, and objects floating in footnotes and endnotes are still not drawn.
- Documents: a picture inside a text box is drawn once, at its own size and
  place in the box's text. The box also took the picture for its own and
  drew a second copy stretched over the whole box, in the body and, now that
  they are drawn, in headers and footers, where it covered letterheads.
- Documents: a running head (a STYLEREF field in a header or footer, such
  as the chapter title above each page) shows the heading of its own page,
  as Word does: the first paragraph of that style on the page, the last one
  with `\l`, else the last one before the page, else the first one after it.
  It showed the text saved with the document on every page. The style is
  named by its name, ignoring case, or by a heading level number. A locked
  field keeps its saved text, as do references to a character style, a
  paragraph number, or a style no paragraph uses. A running head that takes
  more lines than its saved text does not push the body down yet. A simple
  field's quoted argument (a quoted link address, date format or style name)
  is now read without its quotes.
- Documents: a running head whose only switch is `\t` shows the heading's
  text instead of its saved text, since `\t` only changes what a paragraph
  number shows. A running head naming a style whose name ends in a capital
  Greek sigma now finds that style.
- Every format: a drop shadow grows and shrinks with the zoom. Shadows were
  drawn at their 100 % size whatever the zoom, so they were too small zoomed
  in and too large zoomed out, and were the wrong size on a
  high-resolution screen. Shadowed text had the same fault and is fixed with
  it.
- Presentations and documents: a rotated or flipped shape, connector, chart
  or text box is drawn rotated or mirrored, with its text turned along with
  it but never mirrored, where it used to be drawn upright. Clicking and
  selecting text in a rotated slide shape follow the rotation, and in
  documents the text wraps around a rotated text box as it is drawn.
- Presentations: a flipped group of shapes is drawn mirrored inside its own
  box, where it used to be drawn a whole width or height off to one side, and
  a rotated group turns everything in it. Shapes and charts inside a group,
  and shapes in SmartArt graphics, now rotate and flip as they do on their
  own, with clicking and selecting their text following them.
- Documents: text in a shape takes the font colour of the shape's style, such
  as white text on a coloured shape.
- Documents: tracked deletions keep their line breaks.
- Documents: SmartArt diagrams take their space on the page, so the text
  after one no longer moves up over it. The diagram itself is not drawn yet;
  a placeholder marks where it is.
- Documents: text keeps its gap from floating pictures and text boxes
  (usually an eighth of an inch at each side, as Word writes it on the
  object), including tight and through wrapping. It used to run up against
  them, so line breaks and page breaks around floating objects now match
  Word more closely. Room for shadows and glows is not added yet.
- Documents: DATE, TIME, CREATEDATE and SAVEDATE fields show the viewer's
  local time instead of UTC, so header times are right and dates no longer
  change a day early or late near midnight.
- Documents: columns are balanced only where Word balances them, before a
  continuous section break; at the end of a document or before a page break
  they fill one after another, and the "don't balance columns" setting is
  read. Columns of custom widths no longer get a half-inch gap they did not
  ask for.
- Documents: the binding gutter margin is applied, and a negative top or
  bottom margin lets the text run under the header or footer as in Word.
- Documents: hanging indents (references, glossaries, definitions) line up
  as in Word: a hanging indent replaces a style's first-line indent instead
  of adding to it, a tab after the term goes to the hanging indent, and
  tabs on the first line are measured from where that line starts.
  Automatic tab stops in an indented paragraph fall on the same grid as
  Word's ruler, measured from the margin.
- Documents: "Don't add space between paragraphs of the same style" now
  works as in Word: between list items, between paragraphs that use the
  default style, in table cells and in headers, and when only the earlier
  paragraph asks for it. Lists and tables are no longer too tall.
- Documents: pictures in a header or footer table, content control or link
  appear; they were missing, or showed another header's picture when two
  headers both had one. A different first page with no first-page header
  now shows a blank header, as Word does, instead of the normal one, and
  settings turned off explicitly (such as different odd and even pages set
  to "0") stay off.
- Documents: underlined tabs are drawn, so fill-in blanks ("Name: ____")
  reappear. Dotted, dashed, dot-dash, long-dash and wavy underlines, and their
  heavy and double variants, draw in their own style instead of as a plain
  line; an underline's own colour is used; and "words only" underlines skip
  the spaces.
- Documents: shading draws its pattern: "solid" shading in its foreground
  colour (it was missing), percentage shading as the right shade of grey or
  colour, and stripes and crosses as their average tone. Shading, borders
  and page borders given as theme colours use the theme, and documents that
  remap the theme's text and background colours, as dark templates do, are
  drawn with that mapping. Shading set to clear hides shading inherited from
  a style.
- Documents: text with automatic colour is black, as in Word, and turns
  white on a dark background (cell, paragraph or text shading, or a dark
  page colour), so dark table headers and callouts are readable. It was a
  fixed dark grey everywhere.
- Documents: sections set to centre or bottom-align their text vertically,
  as cover and title pages often are, now place it there instead of at the
  top. Text spread over the page ("justified") still starts at the top.
- Documents: the page colour set in Word's Design > Page Color is drawn. Page
  backgrounds made of a gradient, texture or picture show only their solid
  colour, if they have one.
- Documents: the faint grey rectangle around the text area is gone; Word
  does not show one.
- Charts (all formats): horizontal bar charts are drawn horizontally;
  stacked and 100 % stacked bar, column, line and area charts stack; bars
  have the widths and spacing the chart sets; a legend appears only when the
  chart has one, where it says (bottom, top, left, right) and without
  deleted entries; axes the chart hides are hidden, and fixed axis ranges,
  steps, reversed order and logarithmic scales are honoured; line markers
  follow the chart (including none), smoothed lines are curves, and lines
  use their own colour and width; blank cells leave gaps instead of
  shifting later values; categories given as numbers (such as years), or
  not given, are labelled; unnamed series are named "Series1", "Series2" as
  in Office and keep their colours; 3-D bar, line and area charts are drawn
  flat instead of not at all; doughnuts with several series draw every
  ring.
- Charts: charts in Word headers, footers and text boxes appear, floating
  charts in Word are positioned and wrapped like floating pictures instead
  of sitting in the text, and charts inside PowerPoint groups are drawn. A
  Word chart that cannot be drawn shows the picture saved with it, when
  there is one. Pie-of-pie, stock and bubble charts are drawn as a pie,
  lines and a scatter; surface charts are not drawn yet.
- Charts (all formats): pies and doughnuts start their first slice where the
  chart says, pull out exploded slices, and draw the doughnut hole at its
  set size.
- Charts (all formats): value-axis labels use the chart's number format, or
  the data's (percentages show as 50%, currency keeps its symbol and
  thousands separators); display units such as millions divide the labels
  and show their caption; categories that are dates or numbers show in their
  format.
- Charts (all formats): series, points and chart backgrounds given as theme
  colours use the document's theme, and series without a colour cycle the
  theme's accents as Office does, so charts in documents with a non-Office
  theme get their own colours. Individually coloured bars and pie slices
  keep their colour, pies set not to vary colours are one colour, negative
  bars set to invert draw white, and chart and plot area fills and borders
  are drawn (a chart with no fill is transparent, in every format).
- Colours: lighter and darker theme colour variants made with a tint or
  shade are mixed with white or black as the standard defines, so the banded
  rows of PowerPoint's table styles and other tinted fills are pale, not
  saturated. Colour adjustments apply in the order the file lists them, and
  the ones that were ignored now apply: hue changes (which give SmartArt's
  colourful styles their different colours), transparency changes,
  red/green/blue changes, complement, inverse, greyscale and gamma.
- Colours: colours given by preset name, system colour, HSL or linear RGB now
  resolve everywhere, including Word drawings and chart series. Linear RGB
  colours are no longer too dark.
- Presentations: transparent shapes, lines, text and table cells are drawn
  transparent instead of opaque. Pattern fills and slide backgrounds still
  draw opaque, and transparent 3-D shapes are drawn without face shading.
- Fonts: names the font map had silently dropped, such as Consolas, Palatino
  Linotype, Futura and Menlo, now reach their substitute, so monospaced text
  stays monospaced. Georgia uses Gelasio, its metric-compatible equivalent;
  Lato and Poppins load as themselves; Comic Sans uses Comic Neue; Chinese,
  Japanese and Korean serif font names render in a serif face.
- Lists: nested list items indent to their own level even when the paragraph
  style or the document defaults set an indent, and a hanging indent replaces
  a first-line indent instead of adding to it. Text after a number set with a
  tab moves to the next tab stop when the number is wider than the hang, as in
  Word; numbers followed by a space or by nothing are no longer padded out to
  the hang.
- Lists: legal numbering writes every level in digits (1.1, not I.1), and a
  level that refers to a deeper level no longer shows it. A bullet level with
  no bullet text draws no bullet.
- Lists and fields: numbers can be written as 01, 1st, One, First, circled
  and full-width digits, Chicago-style symbols, Chinese, Japanese and Korean
  numerals and syllables, Hebrew, Arabic, Russian, Thai and Hindi letters and
  digits. Letters continue past z as aa, bb, as in Word; this also changes
  the ALPHABETIC field format, which counted on like spreadsheet columns.
- Lists: numbering continues across separate lists built on the same list
  definition, as Word does after copy and paste or merged documents, and
  "restart numbering" restarts the shared count once instead of starting a
  separate list.
- Lists: a paragraph can take its list from its style and its level from
  itself, or the other way round; a list number switched off on the paragraph
  stays off; and heading styles that name a list but no level are numbered,
  or not, as in Word. Tab stops a list level defines now position the text
  after its number.
- Lists: spacing, alignment and right indent set on a list level apply to its
  paragraphs, and numbers aligned right or centred (common for roman
  numerals) sit where Word puts them. Word's custom 001, 002, 003 format is
  shown instead of 1, 2, 3.
- Page numbers: sections restart and format their own page numbers, so
  front matter shows i, ii, iii and a chapter can restart at 1. Page number
  fields honour their own formats (roman, letters, "- 1 -" and the others
  Word offers, also when MERGEFORMAT follows), and section number and
  section page count fields show live values instead of the saved ones.
- Page numbers: a "Page X of Y" footer stays inside the margin once the
  numbers gain digits, because headers and footers are laid out with each
  page's own numbers. Headers and footers span the page's full text width in
  multi-column sections.
- Sections that must start on an odd or even page get one blank page before
  them when needed, judged by the page number shown, and odd and even
  headers follow the page number shown rather than the page's position in
  its section.
- Breaks: text after a page break in the same run of text starts the next
  page, and several breaks in a row each start a page. Column breaks move
  to the next column (a new page when there is none), and a page break in a
  multi-column section starts a new page instead of the next column.
- Headers and footers built from Word's three-part designs (left, centred
  and right text) lay out as designed: the alignment tabs they use now move
  to the centre and the right margin, with their dotted or dashed leaders,
  whatever tab stops the paragraph has.
- Fields: page numbers written by document generators (python-docx and
  others that store the whole field in one piece, or no result at all) now
  appear. A field inside another field's instructions no longer leaks its
  saved value as stray text, so footers such as "Continued" show cleanly.
  Links written as HYPERLINK fields, and page references marked as links,
  can be clicked.
- Pagination: a run of headings kept with the next paragraph moves to the
  next page together instead of stranding the first heading at the page
  foot, counting the space between them. Widow and orphan control also stops
  a paragraph's first line sitting alone at the bottom of a page. A heading
  kept with a paragraph that starts on a new page anyway stays where it is.
- Footnotes and endnotes: numbers count through the document instead of
  restarting at 1 in every paragraph, and the number in the text always
  matches the one at the note. Notes take the document's and the section's
  number format, start value and restart (per section or per page); endnotes
  default to i, ii, iii; a note with its own symbol takes no number. Marks
  are drawn in the reference's own formatting at the usual superscript size.
- Footnotes and endnotes: note text keeps its indents, alignment
  (justified too), spacing and tables, and each note shows its number where
  the note places it rather than in front of every paragraph. The separator
  line is black and Word's length. Notes whose identifier is 0 now appear.
- Comments: a comment whose marked range never ends no longer highlights
  the rest of the document. Comments marked only by their reference, or only
  by the end of their range, as some generators and older Word files write
  them, appear in the panel. A comment listed twice appears once, and its
  text includes words inside links, tables and content controls.
- Columns: a newsletter or brochure layout, with a full-width heading and then
  columns that run onto later pages, no longer draws its second column over
  the heading. The column lines start below it too.
- Borders: paragraph, table and page borders draw at their real weight
  (they were a quarter too thin) and sit at their real distance from the
  text. They draw in their own line style: double and triple rules,
  thick-thin frames, dotted, dashed and dot-dash lines, waves and 3-D
  borders. Each side of a page border keeps its own distance from the page.
- Tables: rows with merged cells keep the table's outer frame. Where two
  cells' borders meet, the one Word shows wins (a cell's own border over the
  table's, then the heavier, then the darker), instead of whichever was
  painted last. Built-in table styles no longer rule lines between header
  cells that Word leaves open, and diagonal cell borders are drawn.
- Paragraph borders: consecutive paragraphs with the same borders share one
  box, such as a code block or a callout: the top on the first, the bottom
  on the last, the "between" rule between them, and unbroken sides. A
  border's width and distance now take room, so a heading's bottom rule no
  longer runs into the next line, and a paragraph that sets only some of its
  borders keeps the rest from its style.
- Paragraph borders and shading now show in headers and footers (the rule
  under a header or above a footer that many templates use), in table cells,
  in footnotes and in text boxes. Nested tables inside header cells are drawn.
- Text borders: boxed words and labels (common in forms and East Asian
  documents) draw their box, one box round neighbouring runs that share it.
- Tables: tables saved by Word 2007 get their style's header row, first
  column and banding back; the look was stored in a form that was not read.
  Header and total rows no longer pick up the band colour, and banding
  starts under the header.
- Tables: cell padding is read for each of the four sides, from the cell,
  the table and the table style in turn, so tables with different left and
  right (or top and bottom) padding wrap and size their rows as Word does.
  Table widths written as "50%" or with a unit, or with no unit type, are
  honoured.
- Tables: rows that leave leading grid columns empty (forms, tables
  converted from PDF or HTML, tables with deleted cells) line up with the
  rows around them instead of sliding to the left edge.
- Tables: a row taller than a whole page (a one-cell layout table, a cell
  with a long text block) now continues on the next page instead of running
  off the bottom, also when the row is set not to break across pages.
- Tables: a table style based on another style (a customised Grid or List
  table style, for example) inherits that style's borders, padding, header
  and band formatting and text formatting, instead of showing as a bare
  grid. Tables with no style use the document's default table style, and a
  table that overrides one border keeps the rest of its style's borders.
- Tables: built-in table styles show their banded columns and their corner
  cells, bands are as wide as the style says, and every leading header row
  is formatted as a header. Style regions now layer as Word layers them, so
  tables without stored look settings get a header row and first column,
  and styles that set no band size are not striped.
- Tables: what a table style sets for every cell, row or the table itself
  now applies: fill, vertical alignment, padding and borders on all cells,
  the table's alignment and indent, and rows kept from breaking across
  pages. A table centred or indented by its style is no longer flush left.
- Tables: rows marked "Repeat as header row" are drawn again at the top of
  every page and column a long table continues onto, also above a row that
  splits across the break. A repeated header is display only: selecting and
  copying see the header once.
- Tables: a table in balanced columns keeps its cells' vertical alignment.
- Tables: thin spacer and rule rows in templates stay thin (empty cells set
  to ignore their paragraph mark no longer force a full line of height),
  and hidden rows take no space.
- Tables: right-to-left tables show their first cell on the right and sit
  at the right margin, with borders and indent mirrored. A row with its own
  alignment or indent is placed by it, and rows that override the table's
  borders or cell padding (common in merged and converted documents) keep
  their own.

### Changed

- Fonts: documents that use those symbol fonts download Noto Sans Symbols 2
  on demand.
- The WebAssembly engine grows by about 125 KB gzipped, to 1.89 MB.

## [0.1.2] — 2026-11-19

### Fixed

- Spreadsheets: while scrolling, the grid and its column headers no longer
  slide out of view and snap back. The grid canvas is now pinned to the scroll
  corner by the browser (`position: sticky`) instead of by a transform written
  on each scroll event, which always trailed the scroll.

## [0.1.1] — 2026-11-13

No change in rendering.

### Changed

- Dependencies: `@xstate/store` 4 and `xstate` 5.33 (`@parasma/headless`), the
  fontsource faces 5.3 (`@parasma/snippet`), and zip 9.4 inside the
  WebAssembly engine, which grows by 3.4 KB gzipped.
- The declaration files are built with TypeScript 7. They export the same
  names and type-check in projects on TypeScript 5.9 or 7.
- Source comments and test descriptions were rewritten so they stand on their
  own.

## [0.1.0] — 2026-11-13

The first public release.

### Formats

- **Word (`.docx`)**: paginated layout following ECMA-376, including sections
  and columns, tables, floating objects with text wrap, headers and footers,
  footnotes, numbering, fields, page borders, watermarks, Office Math, charts,
  EMF pictures, and East Asian and right-to-left text.
- **Excel (`.xlsx`) and CSV**: a continuous, windowed grid with sheet tabs,
  frozen panes, hidden rows and columns, and charts, plus a paginated view.
- **PowerPoint (`.pptx`)**: slides with master and layout inheritance, theme
  colours, shapes, tables, pictures and charts.

### Viewer

- Canvas rendering with text and object selection, copy as plain text and
  HTML, full-text search, zoom, and printing.
- Off-main-thread rendering in a worker, the default for `mountViewer` and
  `createHeadlessViewer`. A worker that stalls is ended and replaced.
- `@parasma/snippet`: `mountViewer` and the `<parasma-viewer>` custom element.
- `@parasma/react` (React 19) and `@parasma/vue` (Vue 3): `useParasma` and
  `<ParasmaViewer>`, both bound to `createViewerSession`, a framework-neutral
  state layer in `@parasma/snippet/headless`.
- All packages share one version and are released together.

### Safeguards

- Packages whose parts expand past the decompression limits are refused
  before parsing (see the README).
- A memory budget stops layout of very large documents and shows the pages
  laid out so far.
