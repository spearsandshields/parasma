# What changed since 0.1.3, in detail

The [changelog](../CHANGELOG.md) has the short version, all that concerns apps,
and the limits against hostile files. This page says what readers see that they
did not see before, format by format, and where it still differs from Office.

## New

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

## Fixed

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
    charts and links in notes are their own, and a link in a footnote can be
    clicked.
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
  selected text of the first cell or column level with it. Marks on the line of
  a picture or an equation are where the line is, and a search match in a
  filled text box, shape or group is marked. The mark was painted under the
  fill.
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
- **Speed and memory**: a long document takes much less memory, 40 and 51
  percent less in the two that were measured, and its pages come sooner. Large
  files open faster in Chrome, the more so the more memory they need. The
  viewer is at rest while nobody uses it. The picture for loading went on
  moving, unseen, behind every open document.
