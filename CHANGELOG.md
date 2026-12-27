# Changelog

Notable changes to the published packages. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change the API; [docs/stability.md](docs/stability.md) lists the surfaces that
are held stable regardless.

## [Unreleased]

Much more of a file shows now, and many files that did not open do. What a
reader notices first:

- **Word (`.docx`)**: shapes, groups, drawing canvases and the legacy (VML)
  drawings of older files are drawn. Tables, footnotes, columns, spacing and
  page breaks follow Word more closely, so a document can have another number
  of pages than before. Equations are set by the measures of their math font,
  and Hebrew and Arabic text reads in its right order.
- **Excel (`.xlsx`)**: cells have their number formats, borders, fills and
  wrapped or turned text. Table styles, pivot tables, conditional formatting,
  sparklines, shapes, comments and links show. A sheet can be printed, on
  pages that follow its page setup.
- **PowerPoint (`.pptx`)**: a slide has what its layout and its master draw,
  the colours and fonts of its own theme, and its tables and text in their
  styles. Speaker notes and comments can be read.
- **Charts**, in all three: titles, data labels, all groups of a chart, second
  axes, trend lines and error bars.
- **Hostile files**: a small file could use up the memory of the browser. The
  limits against that stand under Security.
- **For those who build with the packages**: what is new stands at the end of
  Added, and what an app may have to follow under Changed.

### Added

- **Charts, in all three formats**, show far more of what their file says:
  - Titles of the chart and of its axes. A chart with one series that says
    nothing of a title has the name of the series, as in Office. All texts
    have the fonts, sizes, colours and angles of the file. Long names of
    categories wrap or turn, and some are left out where there is no room. A
    text has at most 2,000 letters.
  - All groups, such as columns with a line, each on its own axes. Only the
    first group was drawn. Axes have their lines, marks and gridlines, and
    cross and have their labels where the file says. Dates stand as far apart
    as they are, and radar charts have labels, markers and filled outlines.
  - Data labels, in the number format and at the place that the file names. A
    chart shows its first 2,000. A label that takes its text from a cell does
    not show that text.
  - Trend lines with their equations, error bars, drop lines, the lines and
    bars of stock charts, and the table of values under a plot.
  - Scatter charts with their points at their two values, and without lines if
    the file has none. The points stood side by side at even distances. Bubble
    charts have the sizes of their bubbles.
  - Plot, titles and legend where the author put them, with gradients,
    patterns and lines. Long numbers beside the plot are no longer cut off,
    and an axis format with quoted text, such as `"$"#,##0`, shows it. A chart
    on a slide has no white ground unless it asks for one. The first series of
    horizontal bars is the lowest bar, as in Office, where it was the highest,
    and the legend goes from the bottom up there. A 3-D line chart, which is
    drawn flat, has its lines. Text drawn after a chart stands in its place.
- **Pictures and effects, in all three formats**: a picture has the colours
  that its file gives it: greyscale, black and white, two tones, more or less
  brightness and contrast, or one colour of it transparent. Glows, soft edges,
  reflections and inner shadows of pictures, shapes and lines are drawn, where
  only outer shadows were. The colours and the effects can differ from Office.
  The text of a shape is not in its reflection, and on a page with more than
  some 250 such objects the last ones have no effects. The tail of a callout
  or a shadow stays when the page is enlarged so far that the rest of the
  shape is out of view.
- **EMF and WMF pictures** are drawn in all three formats, as sharp as the
  zoom asks for: older clip art and logos, equations of older versions of
  Word, and the pictures of embedded objects, also in headers and footers, as
  picture bullets and as the fill of a shape. Only EMF pictures in the text of
  a document were, and a placeholder stood for the others. A few things that
  WMF pictures seldom have are left out, such as patterns in a fill, and a
  picture that cannot be drawn fills no shape.
  - EMF pictures in documents look more as they should. Bitmaps in them, such
    as photos and logos, show with their own colours and transparent parts.
    Text has the size, place and turn that the file gives it, in a font that
    stands for a missing one, and signs in Symbol fonts show. The text of some
    charts was missing. A line no longer begins in the upper left corner,
    which showed as a fan of lines over a diagram. Arcs, holes and dashes are
    drawn. Logos, letters and other shapes that a file gives as an outline of
    lines and curves are filled, where thin lines or nothing showed. A picture
    with room around it keeps its proportions.
- **Shapes, in all three formats**: every preset shape, in documents, on
  slides and on sheets, has the outline of the standard's definitions and
  follows all its adjust values. On slides a hundred of them were plain
  rectangles, among them braces, banners, action buttons, line callouts and
  most flowchart shapes. Pictures cropped to a shape have the same outlines,
  and elbow and curved connectors on slides bend where they should.
  - The text in an oval, an arrow or any other shape stands inside its
    outline. It was laid out in the whole box around the shape. A shape in a
    document that fits its text grows until the text has room inside the
    outline.
  - Freeform shapes whose points are worked out by formulas have their
    outline, and each path its own fill and line. The lighter and darker faces
    of a cube or a can are there with a gradient too. A gradient that runs
    outwards from a corner or the middle does so, where it ran in a line. One
    that spreads as a rectangle or as the shape itself spreads as a circle.
- **Copy of pictures**: an EMF or WMF picture, for which the viewer said "Copy
  failed", goes to the clipboard as a PNG, four times as sharp as the page
  shows it. A picture that the file gives other colours is copied in them, cut
  and turned as it is shown. A picture in the grid of a spreadsheet can be
  selected and copied too, and in the view of pages a picture and a chart.
- **Documents, shapes** without text are drawn: rectangles, arrows, callouts,
  lines, connectors and freehand shapes, in the body, in tables, headers,
  footers and text boxes. They were left off the page.
  - A text box keeps its shape, such as round corners, an oval or an arrow,
    and shapes have their gradients, patterns and dashes, with the lines and
    shadows of the document's theme. A shape filled with a picture shows it
    inside its outline, and a chart in a text box is drawn once. A shape set
    in a line of text takes its room there and wraps to the next line where it
    is too wide. One set to wrap text keeps text out of its frame.
  - Arrowheads have the size Word draws them, on slides too: 2, 3 or 5 times
    as long and as wide as their line is thick, and on a line under 2 pt those
    of a 2 pt line.
- **Documents, groups and drawing canvases** are drawn. Every shape, text box,
  picture, chart and group in one stands where it was put, at the group's
  scale, and turns and flips with it, its text never mirrored. Search and
  links work in them. Most showed nothing, or a simplified older copy that the
  document carries.
- **Documents, text in boxes**: text that does not fit in a text box goes on
  in the box linked to it, as in Word. It was not shown.
  - The text of a table cell, a text box or a shape that the file turns runs
    up or down it, and can be found and clicked where it stands. It was drawn
    across, over many short lines, which made the row of a table too high.
  - A text box that fits its text takes the height of the text. It kept the
    height that it was saved at, which could cut the text.
- **Documents, legacy (VML) drawings**, as Word 2007 and older and many
  programs write them, are drawn in the body, in headers and in footers. A
  freeform shape or a bent connector still takes its room and draws nothing.
  - Text boxes stand where the document places them, with the text around them
    as they say. They were set in the line of their paragraph. They take the
    outline of their shape, turn and mirror. A box that names no fill colour
    is white, the format's default, and one filled `none` is not filled. Line
    weights, fill opacity and colours such as `#c0504d [3205]` are read.
  - Rectangles, ovals, lines, straight connectors and groups, pictures, charts
    in text boxes, signature lines and the previews of embedded objects are
    drawn, turned and mirrored as the document says. A shape sized as a share
    of its page takes that share, an object has the size of its preview, and a
    washed-out picture is as light as Word shows it.
  - Plain WordArt draws its text stretched across its shape. Warped WordArt
    takes its room and is not drawn yet. Horizontal rules are drawn flat,
    without the shading Word can give them.
- **Documents, floating tables**: a table with text around it stands where the
  file puts it, with the text around it, as in Word, also in table cells,
  headers and footers. It stood in the text like any other table, at the left.
  One without room on its page goes on over the next pages.
- **Documents, text frames and drop caps** stand where the file puts them,
  with the text beside or below them: the title of a paper, a note in the
  margin, an address, or a page number at the right or in the middle of a
  footer. Frames stood at the left, and a drop cap above its paragraph, each
  on lines of its own.
- **Documents, form fields and picture bullets**: legacy check boxes show,
  crossed when they are checked, and drop-downs show their chosen entry. Both
  showed nothing. The shading Word gives form fields on screen is not drawn. A
  picture bullet draws its picture in place of a character. It cannot be
  selected as a picture.
- **Spreadsheets, tables and pivot tables** show their styles, on the screen
  and in print, those that are built into Excel and those that a workbook
  defines itself. They looked like any other cells. What a cell has of its own
  goes before the style of the table.
  - A pivot table has the lines and colours of its headers, subtotals and
    totals in all three forms. A small box with a minus or a plus stands in
    front of each item that has others inside. It does not open or close
    anything, and is in print only if the file asks for it. A pivot table that
    Excel has yet to fill does not show.
  - The header cells of a filter and the field captions of a pivot table show
    a small button, with another sign where a filter is set. It does nothing
    and is not in print.
- **Spreadsheets, conditional formatting** shows, on the screen and in print,
  with all kinds of rules, also those that only Excel 2010 and later write:
  values, texts, blank cells and errors, dates, greatest and least numbers,
  averages, duplicates, formulas, colour scales, data bars and all 20 icon
  sets. The order of the rules counts, and so does "Stop If True". Dates count
  from the day on which the workbook is opened, and a week begins on Sunday.
  - A formula can read cells of any sheet, also by a name that the workbook
    defines, and use 43 functions, among them `AND`, `IF`, `ISBLANK`,
    `SEARCH`, `MOD`, `ROW` and `TODAY`. `SUM`, `MIN`, `MAX` and `AVERAGE` take
    a range of cells or a column of a table.
  - This is not as in Excel. A rule does not show if its formula needs a range
    for anything but those four, a range of more than 2,048 rows or of whole
    columns, another part of a table, another file or another function, or if
    it reads a formula whose result the file does not store. A weaker rule
    does not show in its place. A cell is asked for at most 100 rules, and in
    a rule for duplicates a `*` stands only for itself. The icons and the data
    bars are not Excel's to the pixel. A search and a copy have a number as
    the cell's own format writes it.
- **Spreadsheets, sparklines** show, the small charts that Excel 2010 and
  later draw in a cell, on the screen and in print: lines, columns, and win
  and loss, with the colours, marked points, axis, scale and dates of their
  group. One does not show if its numbers are in another file, if their range
  has to be worked out, or if it reads a formula whose result the file does
  not store. Nor do those that share a scale with it. Their exact look was not
  compared with Excel.
- **Spreadsheets, shapes**, lines, groups and text boxes are drawn, on the
  screen and in print, with their text in its fonts, colours and spacing. A
  sheet showed only its pictures and charts. All of them lie on each other in
  the order of the file, where charts covered every picture. A search finds
  the text in shapes, but not that in charts. A sheet has at most 100,000 of
  these objects, one view of it shows the topmost 10,000 and the text of the
  topmost 65,536 letters, and a text has at most 32,767 letters.
- **Spreadsheets, form controls and embedded objects**: check boxes, option
  buttons, drop-downs, lists, buttons, labels, group boxes, spinners and
  scroll bars show, each in the state that the file has. They cannot be used,
  and no macro runs. An embedded object and an ActiveX control show the
  picture that the file has of them. An object does not open.
- **Spreadsheets, notes and comments** can be read. A cell that has one has a
  mark in its upper right corner, red for a note and violet for a thread. A
  box beside the cell shows who wrote what while the pointer is over the cell,
  and after a tap; Escape closes it. The comments panel has all of them with
  their answers, and a click on one goes to its cell. A note that is set to
  show at all times has its box on the sheet, and on paper only if the page
  setup asks for it. What that box has no room for is cut off.
- **Spreadsheets, links** work. A click on a cell, a shape, a picture or words
  in a shape that have a link opens it in a new tab, or goes to the cells or
  the defined name that it leads to. The formula `HYPERLINK` makes a link too,
  if it is all of the formula of its cell and its address can be worked out
  here. As in documents, only web, mail and telephone links open; one to a
  file, to a hidden sheet or to a name that is not there is no link. Not yet:
  the tooltip of a link.
- **Spreadsheets, chart sheets** have their tab and their place among the
  others. They were missing, so that such a workbook could open on the wrong
  sheet, or not at all. The chart is as large as the printed page inside its
  margins, as in Excel. The zoom is the reader's, also where the file asks for
  a chart as large as the window.
- **Spreadsheets, pages and print**: the sheet that shows can be printed, by
  the toolbar and by `print()`, as its Pages view shows it. `print()` refused
  workbooks, and that view was blank with the default settings. More than
  1,000 pages are printed in parts only, by the options `from` and `to`.
  - Pages have the paper, the direction, the margins, the page breaks and the
    scale or "Fit to" of the file. Every page was Letter, upright, with cells
    in their full size, and the last rows and columns of a full page were cut
    off. Paper with a number that the standard gives no size for is Letter. A
    sheet that is made to fit is never enlarged, and its breaks do not count.
  - Where a workbook says which areas of a sheet are printed, the pages have
    only these, each with the rows and columns that the workbook repeats. An
    area that a formula works out, as with `OFFSET`, does not count. Headers
    and footers show, with the date and time at which the workbook was opened.
    Gridlines and headings are there only where the file has them printed.
    Every page had both.
  - Empty cells that only have a font or a number format ask for no pages, and
    hidden rows take no room. Where more than 1,000 empty pages would come
    first, the pages begin with the first that has something on it. A merged
    cell that a page break cuts continues on the next page, with its text on
    the first.
- **Presentations, speaker notes** can be read. A deck that has some has a
  button "Notes" in the toolbar. It opens a panel beside the slides with the
  notes of the slide in view, whose text can be selected and copied. The
  search does not look into them. The notes of a slide have at most a million
  characters and ten thousand paragraphs.
- **Presentations, comments and hidden slides**: the comments on slides are in
  the comments panel, with their replies, both the older kind and the newer
  one with threads. A click on one goes to its place on the slide. The first
  100,000 of a deck are read. A hidden slide says so in its label and is
  paler. It stays in its place, and in print it is as the others are.
- **Presentations, layouts and masters**: a slide shows what its layout and
  its master draw on it, such as logos, bands and lines, and none of it where
  the slide hides the graphics of the background. Of these only the background
  was there. A click, a search and a copy pass over them.
- **Presentations, groups, embedded objects and picture fills**: pictures,
  lines and tables in a group show, moved, scaled and turned with it. An
  embedded object, such as an equation or a workbook, shows the picture that
  the file has of it, and does not open. A picture fills the shape or the
  background that it is for; one that repeats as tiles is stretched. All of
  these were missing. The text in a diagram stands where its shape has room
  for it, and the pictures in it are its own.
- **Presentations, links** on shapes, pictures and words work, those to a web
  or mail address and those to another slide. Links that run a program or a
  macro do nothing.
- **Files with a password** say so, and so do those under rights management, in
  an old binary format (`.doc`, `.xls`, `.ppt`). Of a file in no format that it
  knows the viewer says so, or that the file is damaged. It called them all a
  broken ZIP, and the Vue and React adapters left the page empty. It still asks
  for no password. The message can be read in the dark theme over a workbook
  too.
- **The comments panel** can be used with the keyboard: Tab goes to a comment
  and Enter to its place. The comment that was chosen last has a frame, and a
  panel with thousands of comments opens at once.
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
- Search ends at 100,000 matches. The search box then shows a `+` after the
  number, and `search:changed` says `truncated`.

### Fixed

- **Files that other programs write** open and show in many more cases:
  - Spreadsheets and presentations saved as "Strict Open XML" open. They were
    refused.
  - A document or presentation that holds an uncompressed Office file, such as
    the workbook behind a chart, opens as what it is. It was taken for a
    spreadsheet or a presentation. A file opens, with its lists, theme,
    pictures and charts, also where its parts have unusual names or folders,
    such as `word/trial.xml` or `word/numbering2.xml`, backslashes or other
    capitals in them, or a namespace prefix before their elements
    (`<x:sheet>`). `sniffKind` knows such files too.
  - Texts in UTF-16, ISO-8859-1 or windows-1252, in CDATA sections, and
    characters that a file writes by their numbers, such as `&#8364;` for a
    euro sign, show in every place. A number that stands for no character,
    such as `&#0;`, shows nothing. A font whose name has an `&` in it is
    loaded.
  - A value or a part that is missing or damaged costs only what cannot be
    without it, where it could keep the whole file from opening. A document or
    workbook opens without its styles, and a slide that cannot be read is
    blank and keeps its number. The console of the browser says how many
    slides and objects were left out.
  - Spreadsheets: cells for which the file does not say where they are show
    after the one before them, as in Excel. A cell has its own format where a
    program wrote some formats in two versions, for newer and for older
    readers.
- **Documents, widths of tables**: a table that fits its contents, as Word's
  tables do unless set to fixed widths, sizes its columns as Word does, from
  the widths its cells ask for and what is in them. It took the widths saved
  with the file, which go out of date when another program edits it. A table
  saved without column widths showed only its first column. A table with a
  fixed layout can run past the margin, as in Word. In a document Word opens
  in Compatibility Mode, a table of full width is as wide as the text plus its
  two side cell margins, and the setting "Allow tables to extend into margins"
  counts.
- **Documents, rows of tables**: rows and page breaks in tables are nearer to
  Word's.
  - A cell merged over several rows is one cell. Its text runs down beside
    those rows, in the middle or at the bottom of all of them where the cell
    says so, and goes on with them on the next page. It stood in the first row
    and made that row as tall as all of it.
  - The width of the horizontal borders counts, so what follows a table starts
    lower. Where a page cuts a table, each part has a border above and below
    it. No border is drawn over the text beside it, and of two thin ones at an
    edge the wider one shows.
  - A row starts on a page only when its first line and its minimum height fit
    there, and each cell is cut where its own lines end. Lines could be drawn
    in the bottom margin, or below the page.
  - A page or column break inside a table cell does nothing, as in Word. A
    table goes below a floating picture or text box that stands where it
    starts, or beside it if it has the room. It ran through it.
- **Documents, tables inside a table's cell**, at any depth, have their
  shading and borders, their alignment and their spacing. Only their text was
  drawn, at the left and at the top of the cell, and that of a table nested
  deeper was missing, as was text before a page break in all columns but the
  first.
- **Documents, pages and sections**: each page of a long paragraph or table is
  filled to its own height. Each ended where the first of them did, also where
  its header or footer had another height. Where a section ends in mid-page
  and the next one goes on below it, the page keeps the header, footer, page
  number and margins of the first, as in Word.
  - The space that wide line spacing adds below the last line of a page may
    run into the bottom margin, as in Word. On a page without a header or a
    footer the text goes to the page's margins. A page break after a line that
    is full to the end is no longer lost, and a border for the first page only
    is on the first page of its own section.
- **Documents, columns**: balanced columns share their lines out evenly, and
  no longer lose the rest of a paragraph from the page before, pictures over
  the text, or the page's notes. The text after a section in columns starts
  below the tallest column, where it could be drawn over the others. A table
  row that is longer than a column goes on in the next one, where the rest of
  it was drawn over its beginning. A picture or a table row that is too tall
  for columns that start low on a page goes to the next page, where it could
  run off the paper. In columns of unequal width, page and column
  breaks work, and the text keeps its spaces, the order of Hebrew and Arabic
  words, and the indent of a paragraph that starts at the top of a column.
- **Documents, spacing**: the space before and after a paragraph is what Word
  gives it. Automatic spacing is 14 pt, whatever the size of the text, and
  nothing between two items of a list or at the top and the bottom of a table
  cell. It was as tall as the text. The space before the first paragraph after
  a page break is dropped, and a heading stays with the table that it is kept
  with.
  - A line is as tall as its font has it where the file names no line spacing,
    as in Word. It was at least 13.2 points tall, so a document could take
    more pages. Text on lines of a least or an exact height stands where Word
    sets it, and the shading and borders of a paragraph stand where its lines
    do. With wide line spacing the shading hid the line above.
- **Documents, alignment and line ends**: a justified, right-aligned or
  centred line is aligned by its letters. It counted the space it wraps at, so
  it ended short of the edge, or stood off the middle. Justified text in a
  table cell fills the cell, and distributed text and Arabic justification
  work. All were set flush left. A line beside a floating picture is centred
  or right-aligned in its room.
  - A word whose letters have more than one format stays on one line, and so
    does a bracket, a quotation mark or a full stop with the word it belongs
    to.
- **Documents, tabs**: numbers at a decimal tab stand with their decimal signs
  below each other where they have separators for the thousands too. Text
  after a right tab stop at the right margin stays on its line, as in a
  three-part header, and what comes after a line break no longer moves the
  text at a tab stop.
- **Documents, headers and footers**: body text wraps around a picture, chart
  or text box in a header or footer that is set to wrap text, as in Word. It
  ran underneath. Everything a header or footer holds is drawn under the
  page's text, so a background picture no longer hides it. Lines of a header
  or footer that stand more than a page's height off the page are left out,
  and a search does not find them.
  - A running head (a STYLEREF field in a header or footer) takes the height
    of the heading it shows on each page, as Word does. A longer one
    overlapped the body. It shows at most 10,000 characters.
  - Watermarks stand where their document places them, which in Word's gallery
    is the middle of the margins, not of the page, and every one that a header
    holds is drawn, but for hidden ones. A text watermark draws in its font or
    its substitute and is as wide as its shape. A long one ran off the page.
  - Page numbers and note marks in a text box in the body show their page's
    values.
- **Documents, footnotes and endnotes**: the text of a page ends above its
  footnotes, as in Word, where the last lines ran on under them. A line whose
  note has no room goes on to the next page with it, and a long note goes on
  at the foot of the next page.
  - Footnotes stand on the page of the line that refers to them, or right
    under the text, and in the columns of their section, as the file asks and
    as in Word. The line above them is the one the file sets. Notes that a
    table refers to are no longer missing. Endnotes stand after the text of
    the document, or of their section. They stood at the foot of the page that
    refers to them.
  - Search finds the text of notes, and it can be selected and copied. A
    selection stays in the text it starts in. A copied reference has the
    number that its page shows, where each page starts at 1 again. Pictures,
    charts and links in notes are their own, and a link in a footnote can be clicked.
- **Documents, floating and inline objects**: a floating object that text
  wraps around, and that has no room left on its page, goes to the next column
  or page with the line it belongs to, as in Word. A picture moved without its
  text, and a shape ran off the page. In a document in one of Word's older
  compatibility modes it moves up to the edge of the paper instead.
  - The room that a file asks for the shadow, the glow or the turn of an
    object counts. A line with a low picture or a thin rule is at least as
    tall as a line of text, where lines ran into each other. A picture that
    text does not wrap around stays on the page of its paragraph, where one
    below the edge of the paper brought blank pages. Text after a section
    break wraps around an object that reaches down from the section before.
  - A drawing the viewer cannot draw, such as a locked canvas, a picture that
    links to its image rather than embedding it, or a SmartArt diagram, takes
    its room and shows a placeholder. A SmartArt diagram that carries a
    picture of itself shows that picture.
- **Documents, equations** are set by the measures of their math font, and
  look as their file asks.
  - Every character shows, where a "<", ">" or "&" was left out. Letters take
    the alphabet set for them, such as double-struck or script, are upright,
    italic or bold as the file says, and have its colours, sizes and fonts. A
    minus is as long as a plus.
  - Fractions, scripts, limits, roots and accents stand where the font says
    they do, with space around operators. Most lines with an equation were too
    high, and parts of some ran into each other. Fractions are stacked, skewed
    or linear as the file asks. In a line of text, sums, integrals and stacked
    fractions are small, as in Word. Boxes, bars, strikes and phantoms look as
    the file says.
  - An equation on a line of its own is centred, unless it or the document
    says otherwise. The alignment of its paragraph moved it to the side. One
    wider than its line continues on the next, as in Word, where it ran off
    the page. It breaks at an operator, and at the line breaks that the author
    set.
  - Matrices and equations set one over another have the distances and the
    alignment that Word or the file gives them. An empty cell of a matrix
    shows a dotted square, as in Word, unless the matrix hides them.
- **Documents, Hebrew and Arabic text**: punctuation at the end of a word sits
  on its left, and the space between two words stays between them, where the
  words ran together. Text in a direction element and runs marked
  right-to-left stand in their order, where they were read as plain text. A
  right-to-left mark (U+200F) counts in a line without Hebrew or Arabic too.
  - In a right-to-left paragraph, left and right alignment, the indents and
    the number of a list item change sides, as the format defines. The last
    line of a justified one ends at the right margin.
  - Text marked right-to-left or complex-script has its complex-script font,
    size, bold and italic throughout, its Latin letters and digits too, as
    Word sets it. Hebrew and Arabic letters that a font does not have, such as
    Calibri, come from a bundled face, Arimo or Noto Sans Arabic, which the
    viewer loads for them. Their widths were an estimate. East Asian, Hebrew
    and Arabic text keeps its ligatures whatever the document's ligature
    setting.
  - The medium and high kashida settings lengthen one join between the letters
    of each Arabic word, as Word does. Search and copied text do not see the
    lengthening, and a font with no kashida keeps its words as they are.
  - Search finds text of more than one word, in the order it reads, and marks
    and selections cover the letters that they are for.
- **Documents, smaller things**: a word too wide for the room beside a
  floating picture goes to the other side or the next line, where it was drawn
  over the picture. Lighter and darker shades of a theme colour are the
  colours Word shows. They came out greyer. The number of a heading with
  several bookmarks is as large and bold as the heading. Text taller than the
  shape it is centred in, and a table wider than its text box, are no longer
  cut off. A web address with several parts after its `?` opens as it was
  written, without `&amp;` for the `&` between them.
- **Documents, fonts**: a font used only in a text box, a shape, a note, the
  numbers of a list or a table style is loaded. Such text was drawn in a
  fallback font. Text in Arial Black is bold where that font is not at hand.
- **Documents, selection and marks**: a click or a drag in a table, or in text
  in columns, selects the text under the pointer. A picture, an equation or a
  note's number in a line is highlighted when the selection has it, and a drag
  can end on it. They were highlighted when the paragraph's first letter was
  selected, wherever they stood, and a drag that ended on one selected from
  there back to the start of the paragraph. In a table or in columns, a click
  selected text of the first cell or column level with it. Marks on the line of a picture or an
  equation are where the line is, and a search match in a filled text box,
  shape or group is marked. The mark was painted under the fill.
- **Spreadsheets, columns and rows**: columns are as wide as the file says.
  They were wider: one of 64 pixels took 78, so fewer fitted on the screen and
  on a page.
  - A row that has no height in the file, as many programs write them, is as
    high as its text needs, for lines that wrap, turned text and larger fonts,
    as in Excel. Such rows had the default height, and most of a longer text
    was not to be seen. The sheet prints on more pages then.
  - A title merged over empty columns has its whole width in the grid. It was
    cut off after the last column with a cell of its own.
- **Spreadsheets, the look of a cell**: a cell that names no format has the
  font and size of the workbook's first one. Text and borders without a colour
  are black, not grey. Text stands at the foot of its row, or at the top or in
  the middle where the file asks for that. It always stood in the middle.
  - A row or a column that is formatted as a whole shows its colour and its
    borders all the way. Dashed, dotted, hair, double and diagonal borders
    show. They were solid lines or missing. Where two cells next to each other
    ask for different borders, the wider one shows, as in Excel.
  - Patterns and gradients fill a cell, which showed nothing. A gradient that
    goes out from the middle of the cell is drawn in the one colour between
    its own. A colour that the file asks for lighter or darker is so, and a
    cell filled with the automatic colour is white and hides the gridlines, as
    in Excel. No thin lines show between coloured cells, at any zoom.
  - A sheet whose zeros are switched off shows none, while a copy, a search
    and the formula bar still have the 0. One whose row and column headings
    are switched off shows none in the grid.
- **Spreadsheets, text in a cell**: "wrap text" breaks a text into lines
  inside its cell, and so do the justified and distributed alignments. The
  text ran over the cells next to it, or was cut off there. "Shrink to fit"
  makes a text or a number smaller until it has room.
  - Words with fonts of their own show them, where all of a text was in the
    font of its cell. Underlined, struck out, raised and lowered text looks
    so. Indented cells are indented, a title "centered across selection"
    stands in the middle of its empty cells, and a value whose cell is to be
    filled with it repeats as often as it fits.
  - Text that its cell turns, slants by any angle or sets with its letters
    below each other is drawn so. It was drawn level, over the cells beside
    it, and a number was made tiny. A cell that has a border slants with its
    text, as in Excel. A turned number that is longer than its cell is high
    shows as `####`.
  - A long text that runs over the empty cells beside it leaves them their
    colour and their borders, and stops at a cell that holds an empty text, as
    in Excel.
- **Spreadsheets, merged cells**: a box around a merged title has all four
  sides, also where the file has the lines on the last cells of the title, as
  Excel writes them. No gridline runs through a merged cell, and a long text
  next to one ends there. Scrolling and searching a sheet with very many
  merged cells is fast.
- **Spreadsheets and charts, numbers** show as their format asks in many more
  cases.
  - Accounting formats such as `_($* 1,234.50_)` printed their own signs. In a
    cell the `$` now stands at the left edge and the digits at the right, and
    those of `(1,234.50)` are below those of `1,234.50`. A format can fill a
    cell with dots or dashes and colour a number, as `[Red]` and `[Color 10]`
    do. A copy, a search and the labels of a chart have ` $1,234.50 `, and no
    colour. Also right now: the built-in currency formats, currency signs such
    as `[$€-407]`, conditions such as `[>=1000]`, thousands shown as `13K`,
    optional digits (`#.##`), hidden zeros, and text formats such as
    `"Bob "@`.
  - 1.5 days as `[h]:mm` is `36:00`, and it was `[12]:00`. 5.25 as `# ?/?` is
    `5 1/4`, and `0.00E+00` and `##0.0E+0` have their exponents. Minutes are
    no longer taken for months in `mm:ss`. Also right now: tenths of a second,
    `4:33 P`, `mmmmm`, and the built-in formats 27 to 36 and 50 to 58 for
    dates. Dates in a workbook with the 1904 date system were four years and a
    day early. A date before 1900 or after 9999 shows as `####`.
  - A number that is wider than its cell no longer loses digits, which read as
    another number. A plain one has as many decimals as fit, or an exponent,
    and at most 11 characters, as in Excel: 0.1+0.2 shows `0.3` and not
    `0.30000000000000004`, and a very large one `1E+20`. One with a format of
    its own, `TRUE` and errors show in full or as `####`. A copy and a search
    have the whole number, and the formula bar shows 15 digits.
  - 1.005 with two decimals is 1.01, not 1.00, and a negative number that
    rounds to zero is `0`, not `-0`.
- **Spreadsheets, texts and names**: a cell with a line break could read
  `one_x000D__x000A_two`. It shows its text. A text loses blanks at its ends
  that the file does not ask to keep, as in Excel. A sheet called "R&D" reads
  so on its tab, and has its pictures and charts, which were missing. Tabs
  have the colours that the author gave them.
- **Spreadsheets, pictures and charts** that the author hid do not show, and
  those that are not to be printed are not on a page. Pictures in a group
  stand at their places in it. A picture that the file places further than its
  cell reaches ends at the edge of that cell, as in Excel. No picture or chart
  shows in the place of another any more.
- **Presentations, themes**: each slide has the colours and the fonts of its
  own theme. In a deck with more than one, all slides had those of a single
  theme, and which one it was could change each time the deck was opened. A
  slide or a layout that swaps its light and dark colours has them swapped. A
  shape, a line or a background that takes its look from a style of the theme
  has its gradient or picture, its line and its shadow.
- **Presentations, order of objects**: the objects of a slide lie over each
  other as in PowerPoint. All pictures lay under all shapes, so that a photo
  could hide behind the box it should cover. Clicks, links, selection and
  search go by the same order. Objects that the author hid no longer show.
- **Presentations, lines** thinner than a pixel are drawn at their width, and
  those of a shape style at the width of the theme. A gradient line takes its
  first colour. A connector drawn as an ordinary shape has its arrowheads and
  its elbow or curve.
- **Presentations, tables**: a table looks as its style says, also where the
  file only names one that PowerPoint has built in, as decks that other
  programs write do. Such a table had no colours and no lines. Not yet: the
  built-in styles other than Medium Style 2, Light Style 2, Themed Style 1 and
  2 and the table grid, which stay plain where the file does not define them.
  - A row is as high as its text needs, and those below it move down. The text
    ran over them. A cell after merged ones stands in its own column. A cell
    can have a gradient, a pattern or a picture, diagonal and double lines,
    and a text that runs up or down. A table that runs from right to left has
    its first column at the right.
- **Presentations, text** looks as the layout, the master and the presentation
  say where it says nothing itself: its font, size, colour and alignment, its
  place in its box, and the fill and outline of its placeholder. Much of it
  came out plain. A picture in a placeholder without a place of its own is no
  longer missing.
  - Lines and paragraphs stand where PowerPoint has them, and a text that
    PowerPoint shrank to its box is that small here too. Line breaks, blank
    paragraphs, capitals, tabs and the number of the slide show, and so do
    lines under and through letters, raised and spaced letters, and text that
    runs up or down its box.
  - A text has a bullet only where something gives it one, with its own sign,
    size and colour. Signs of Wingdings and Symbol show as those signs. The
    numbers of a list go on after a blank paragraph and begin again where a
    new list does.
  - A copy has the line breaks, the list with its numbers and the links. A
    part of a turned or shrunk text is selected where it is shown.
- **Presentations and spreadsheets, text in shapes**: a word that is wider
  than its box goes on in the next line. It ran out of the box. Justified and
  distributed lines, tabs, columns and highlighted words are drawn as the file
  says. Hebrew and Arabic text runs from right to left, with its bullets and
  indents, and is clicked, found and copied as it reads. In vertical text the
  East Asian letters stand upright, and in stacked text all letters stand
  below each other. All of this holds for tables on slides too, but for the
  columns, which a cell cannot have.
- **Zoom**: pages keep to the zoom that the toolbar shows. After a file that
  was zoomed, the next one could have the old zoom while the toolbar said
  100%. The page in view stays in view when a window or a panel changes the
  room for the pages. A fit goes by the paper of the sheet that shows, and a
  zoom that was set by hand stays.
- **Search in spreadsheets**: a search of the whole workbook gives each match
  once. It gave each several times. It goes to a match on another sheet, also
  in the view of pages, where it opened the sheet and stayed where that was
  left. In that view the formula bar no longer keeps a cell of the sheet
  before, and a match that is on no page, as outside the print area, is shown
  in the grid. An app that reveals matches itself (`searchReveal: "manual"`)
  gets a `grid` target for it. It got the top of the sheet's first page.
- **Print** waits for the pictures of each page. One could come out as a grey
  box right after a document was opened. A page that has another shape than
  the first one is made smaller to fit the paper. It ran on over a second
  page. What is selected and what a search has marked stays so on the screen,
  and is printed without the marks, which were on the paper too. An app that
  draws a page itself has it without them by `renderPage()` with
  `marks: false`.
- **Selection and links**: the line around a selected picture is around that
  one alone, where a file shows the same picture several times. The toolbar
  says "Copied the picture" or "Copied the chart". It said "Copied 0 chars".
  In worker mode a copy of a chart has only its numbers, and it says so. A
  drag that ends on a link no longer follows it.
- **For apps, errors**: a file that fails to load is told once, by `error` and
  by `parasma-error` of the element. It was told twice where it came from
  `src` or from the explorer, and also when the reader had opened another file
  in the meantime. A file that can be read and then has nothing to show, or
  cannot be laid out, has the status `error` in the Vue and React adapters too.
  It was `ready` there, and a layout that failed was told nowhere.
- **Speed and memory**: a long document takes about a third of the memory that
  it took, and its pages come sooner. Large files open faster in Chrome, the
  more so the more memory they need. The viewer is at rest while nobody uses
  it. The picture for loading went on moving, unseen, behind every open
  document.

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
