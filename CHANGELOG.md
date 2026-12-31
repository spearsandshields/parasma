# Changelog

Notable changes to the published packages. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change the API; [docs/stability.md](docs/stability.md) lists the surfaces that
are held stable regardless.

## [0.2.1] — 2026-12-31

### The viewer

- **A calmer toolbar.** It shows the file's name and kind, and keeps page and zoom
  controls in the middle. Sizes and fits are in one menu beside the zoom level.
- **A search button.** Ctrl+F and ⌘F still work too.
- **Works on a phone.** The toolbar fits any width and moves the rest into a menu.
  The file list opens over the document and closes when you pick a file.
- **Turn slides with the arrow keys.** Page Up and Page Down work as well.
- **A simpler file list.** Give your entries a `group` and those are the headings, in
  your order. Without groups, files are listed by format. Groups you open stay open.
- **Your toolbar buttons sit at the far right.** Content in the `toolbarTrailing` slot
  now comes after the viewer's own buttons. The toolbar no longer says "ready"; it
  shows a status only while a file or its fonts load, after an error, to confirm a
  copy, or when only the first pages of a very long document are shown.

### Fixes

- **Wide pages open whole.** A Word page wider than the window opens at the window's
  width instead of being cut off.
- **Comments no longer cover the page.** Word pages make room for them, as sheets and
  slides already did.
- **No controls for a file that didn't open.** The page number, zoom and print
  buttons are gone until there is a document.
- **Readable in the light theme.** Amber text on white is darker.
- **Zoom stays at your cursor.** What's under the cursor when you pinch stays under
  it. Before, it slipped a little for every page above the one you were on, slipped
  sideways when pages had different sizes, and could jump in a large workbook.

### For developers

No exported name, event or option is gone. If you style the viewer or test its
interface, read this before you update:

- **Class names.** `.ps-spacer` and `.is-group` are gone. `.ps-fit` no longer wraps a
  "Fit" button; the button that opens the zoom menu is `.ps-zoompick`. The toolbar
  is now `.ps-lead`, `.ps-middle` and `.ps-trail`.
- **Colours and sizes.** `--ps-inset` is now the ground of fields and grouped
  controls. It, `--ps-hairline`, `--ps-text-muted`, `--ps-text-faint` and
  `--ps-accent-soft` have new defaults, and so has `--ps-accent` in the light theme.
  `--ps-toolbar-h` is 48px, not 46px. `--ps-raised`, `--ps-radius` and
  `--ps-radius-s` are new.
- **Narrow toolbars** hide buttons instead of scrolling. At 760px and less, print,
  full screen and theme are in a menu. At 520px and less, the buttons for the
  previous and next page and for zoom in and out are hidden too.
- **`ExplorerEntry.group`** is now a heading of its own, not a group inside a format.
  Entries without one are under "Other". A group of more than 8 entries starts
  closed, unless it is the first.
- **Keyboard.** The pages can be reached with Tab. On slides, the viewer handles the
  left and right arrows, Page Up and Page Down while it has the focus.
- **Opening zoom.** The new width for wide Word pages also applies to
  `createHeadlessViewer` and the Vue and React adapters.
- **Stand-ins for `DomBinding`** need `openAtWidth()`.

## [0.2.0] — 2026-12-28

**Workbooks with their styles and charts, slides with their templates, Word pages
closer to Word**

Parasma now shows far more of what's in your files. Workbooks have their styles,
charts and pivot tables, slides follow their templates, and Word pages break much
closer to where Word breaks them.

### Highlights

- **See workbooks as they were designed.** Table styles, pivot tables, conditional
  formatting, sparklines, shapes and notes all show.
- **Print spreadsheets.** Print the sheet you're on. Pages follow the file's
  paper, margins, print areas, headers and footers.
- **Read speaker notes and comments.** Open them beside the slides, and click a
  comment to go to its place.
- **Get complete slides.** Logos, backgrounds, theme colours and fonts come from
  the slide's own template.
- **Open older Word files.** Legacy drawings, text boxes and watermarks appear
  where they belong.

### Word

- **Shapes and drawings.** Arrows, callouts, groups and canvases are drawn, with
  their gradients and shadows.
- **Tables.** Columns size to their content, merged cells flow across pages, and
  floating tables have text around them.
- **Footnotes and endnotes.** They sit where Word puts them, and you can search
  and copy them.
- **Equations.** Fractions, roots and matrices are properly spaced, and long
  equations wrap.
- **Text frames, drop caps and form fields.** They show in their place, and check
  boxes and drop-downs show their saved state.
- **Hebrew and Arabic.** Text, punctuation and lists read in the right order.

### Excel

- **Numbers and dates.** Currency, accounting, fractions and custom formats show
  as intended. A number too wide for its cell no longer loses digits.
- **Cells.** Wrapped, turned and mixed-format text, borders, patterns and merged
  titles all display.
- **Links and form controls.** Links work, and check boxes, buttons and lists show
  their saved state.
- **Chart sheets.** They have their own tab.

### PowerPoint

- **Tables and text.** Both follow the deck's styles, with the right bullets,
  spacing and row heights.
- **Groups and embedded objects.** Pictures, lines and tables in groups show, and
  so do the previews of embedded files.
- **Links.** Jump to another slide or open a web page.
- **Hidden slides.** They're marked and shown paler.

### Charts and pictures

- **Richer charts.** Titles, data labels, second axes, trend lines and error bars,
  in all three formats.
- **Old artwork.** WMF pictures are drawn, EMF pictures show in workbooks too, and
  you can copy either as a PNG.
- **Picture effects.** Recolouring, glows, soft edges, reflections and inner
  shadows show.

### Fixes

- **Opening files.** Strict Open XML files open, and so do more files from other
  programs and many slightly damaged ones. Password-protected files say so.
- **Search.** The first Enter goes to the first match, not the second, and search
  moves between sheets.
- **Selection.** The highlight matches what you copy, also in tables, columns and
  notes.
- **Zoom and print.** "Fit" stays a fit when the window changes, and printing waits
  for every picture.
- **Memory.** A 180-page Word document we measured in Chrome takes 86 MB, down
  from 130.

### Upgrading

- **Notes and comments are visible.** Decks with speaker notes have a **Notes**
  button, and the comments panel covers workbooks and slides. Use
  `speakerNotes: false` in `mountViewer()` to hide the button. The notes stay in
  the file.
- **Workbooks open on the sheet they were saved on.** Hidden sheets have no tab.
  If you draw your own tabs from `sheets`, use `sheetTabs()` or leave out those
  whose `state` is not `"visible"`.
- **Page counts can change.** Word documents and printed sheets now follow the
  file more closely.
- **Sheet numbers can change.** Chart sheets count as sheets now.
- **The download grows.** The WebAssembly engine is 2.08 MB gzipped, about 0.19 MB
  more.
- **Some workbooks use more memory.** Two we measured in Chrome take 29 MB instead
  of 19, and 66 MB instead of 35.

### Not yet

Warped WordArt, surface charts and the newest chart kinds, chart labels that take
their text from a cell, slicers, right-to-left sheets, month names in other
languages, and search in headers and footers.

### For developers

#### Changed

- **`createSheetTabs()`** no longer takes `onSheetChange`. Listen to `sheetChange`,
  which now fires for every change of sheet, not only for clicks on a tab.
- **`createCommentsPanel()`** takes `reveal` instead of `scrollToAnchor`.
- **Viewer stand-ins in tests** need `linkAt()` for `linksPlugin`, `linkAt()` and
  `gridCellAt()` for `cursorPlugin`, `gridCommentAt()` for `commentsPlugin`, and
  `pictureAsShown()` for `clipboardPlugin`. A typed `sheetInfo()` needs `kind`,
  `state` and `tabColor` for each sheet.
- **`search.next` and `searchNext()`** start at the first match. "Previous" starts
  at the last. Results end at 100,000, and `search:changed` then says `truncated`.
- **`searchReveal: "manual"`** gives a `grid` target for a match that is on no page.
- **`ObjectRef.index`** tells apart copies of one picture on a page. It was always 0.
- **`zoom:changed`** has `fitMode`, and also fires when only that changes.
- **The grid and its pages** begin at A1, not at the first used cell.
- **A file that fails to load** gives one `error`, not two. In the Vue and React
  adapters a failed layout sets the status `error`.

#### Added

- **Loading.** `UnsupportedFormatError` has a `reason`: `"password-protected"`,
  `"rights-managed"`, `"legacy-binary"` or `"unrecognized"`. `sniffCompoundFile()`
  gives it without loading. Pass the file's name as the second argument of `load`
  to show it in sheet headers.
- **Sheets.** `sheetInfo()` has `state`, `tabColor` and `kind`, `load()` gives
  `activeSheet`, and `sheetTabs()` lists the sheets to show as tabs.
- **Links.** `linkActivate` fires in workbooks and slides too. `linkAt()` finds the
  link at a point of any document, and `selection.selectCells` selects cells by
  number. Places on no page have `offPages`.
- **Comments.** `comments()` covers workbooks (`cell`) and slides (`page`,
  `anchorX`, `anchorY`), with `answers` for replies. `commentHover` fires over a
  cell with notes: `@comment-hover` in Vue, `onCommentHover` in React and
  `parasma-comment-hover` on the element. `goToComment()`, `comments.ofCell` and
  `createCommentBox` are new.
- **Slides.** `slideNotes()`, `hasSlideNotes()`, `notesPlugin` (`notes.of`,
  `notes.available`, `notes:changed`), `links.resolve` and `createNotesPanel` give
  you the notes. `load()` gives `hiddenSlides`.
- **Pictures.** `pictureAsShown()` draws a picture as the page shows it, and
  `picturesSettled()` waits for those still being drawn. Clipboard flavors have
  `shown()` and the kind `sml-object-image`.
- **Printing.** `print()` works for workbooks. Above 1,000 pages, pass `from` and
  `to`. `renderPage()` with `marks: false` leaves out selection and search marks.

### Security

This release adds protection against files built to freeze or crash the page.
**We recommend upgrading**, especially if you show files from people you don't
know. Keep the worker on, as it is by default.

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
