# Changelog

Notable changes to the published packages. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Until 1.0, a minor version may
change the API; [docs/stability.md](docs/stability.md) lists the surfaces that
are held stable regardless.

## [Unreleased]

### Added

- Spreadsheets: `sheetInfo()` says of each sheet whether the workbook hides it
  (`state`), the colour of its tab (`tabColor`) and whether it is a sheet of cells
  or a chart sheet (`kind`), and what a load gives has the sheet that the workbook
  opens on (`activeSheet`). `sheets.list`, `sheets:changed` and the `sheets` of the
  Vue and React adapters have the first three as well. Hidden sheets stay in these
  lists, so the numbers of the others do not change. An app that draws its own tabs takes those of `sheetTabs()` from
  `@parasma/headless`: the visible sheets, and the active one even if it is
  hidden.
- Spreadsheets and presentations: `linkActivate` comes for a click on a link here too. An
  `anchor` that leads to cells says which ones and where they are (`sheet`), and one that
  leads to a slide is called `slide:2`. In `@parasma/core`, `linkAt()` has the link at a
  point of any document, where `linkRects()` lists those of a Word page, and
  `bookmarkPosition()` finds such places as well. A stand-in for the viewer that a test
  gives to `linksPlugin` or `cursorPlugin` needs `linkAt()` now. `selection.selectCells`
  selects cells by their numbers.
- Spreadsheets: the viewer has a new event, `commentHover`. It tells which notes and
  comments the cell under the pointer has and where that cell is, for an app that shows
  them in its own way. A tap on the cell gives it as well. The Vue adapter has it as
  `@comment-hover`, the React adapter as `onCommentHover` and `<parasma-viewer>` as
  `parasma-comment-hover`. `goToComment()` brings the cell or the line of a comment into
  view. In `@parasma/core`, `comments()` has the notes and threads of a workbook, each
  with its `cell`, and an answer with the comment that it `answers`. The command
  `comments.ofCell` has those of a cell at a point of the grid. An app that makes the
  comments panel by itself gives `createCommentsPanel` a `reveal` function in place of
  `scrollToAnchor`. A stand-in for the viewer that a test gives to `commentsPlugin` needs
  `gridCommentAt()` now.
- Presentations: the notes of the speaker can be read. A deck that has some has a button
  "Notes" in the toolbar. It opens a panel beside the slides with the notes of the slide in
  view, which goes with the reader from slide to slide, and whose text can be selected and
  copied. The search does not look into the notes. In `@parasma/core`, `slideNotes()` has
  those of a slide, as a text and as paragraphs, and `hasSlideNotes()` says whether there
  are any. `@parasma/headless` has a `notesPlugin` with the commands `notes.of` and
  `notes.available` and the event `notes:changed`, and `links.resolve` for a link in such a
  text. An app that builds its own interface has the panel as `createNotesPanel` of
  `@parasma/snippet/chrome`, and `follow()` of the DOM binding for its links. The notes of a
  slide have at most a million characters and ten thousand paragraphs.
- Presentations: the comments on slides are in the comments panel, with their replies, both
  the older kind and the newer one with threads. A click on one goes to its place on the
  slide. In `@parasma/core`, `comments()` has them, with the slide as their `page` and their
  place on it as `anchorX` and `anchorY`. The first 100,000 of a deck are read.
- Presentations: a hidden slide says so in its label and is paler. It stays in its place among
  the others, and in print it is as the others are. `load()` of `@parasma/core` gives the
  hidden ones as `hiddenSlides`.
- Documents, spreadsheets and presentations: `pictureAsShown()` of `@parasma/core` draws a
  picture that its own bytes do not show: an EMF or WMF picture, or one that the file gives
  other colours.
  A flavor for the clipboard has it as `shown()`. The `index` of an `ObjectRef` says which one
  it is where a page shows the same picture several times; it was always 0. A stand-in for the
  viewer that a test gives to `clipboardPlugin` needs `pictureAsShown()` now.
- Documents, spreadsheets and presentations: a file that is protected with a password says so,
  and so does one under rights management or in an old binary format (`.doc`, `.xls`, `.ppt`).
  The viewer called it a broken ZIP or said nothing. It still asks for no password. An app can
  tell such a file from a damaged one: `load()` rejects with an `UnsupportedFormatError`, whose
  new `reason` is `"password-protected"`, `"rights-managed"` or `"legacy-binary"`, and
  `"unrecognized"` for a file in no format that it knows. In `@parasma/core`,
  `sniffCompoundFile()` has the reason without a load.
- `picturesSettled()` of `@parasma/core` waits for the pictures that are being decoded or drawn,
  and says how many have come so far. An app that paints a page only once, to print or to save
  it, asks before and after, and paints the page again if the number is another one.

### Fixed

- Charts: a chart shows its title and the titles of its axes. One with a single series that
  says nothing of a title has the name of the series for it, as in Office. All its texts
  have the fonts, the sizes, the colours and the angles that the file gives them, where they
  were small letters of one font, and the viewer loads the fonts that charts ask for. Long
  names of categories go on in a second line or turn, and some are left out where there is no
  room for all. They ran into each other. A text of a chart has at most 2,000 letters.
- Charts: the plot, the titles and the legend stand where the author put them. The plot has
  the room that the labels leave it, so that long numbers beside it are no longer cut off.
  Bars, slices, grounds and titles have the gradients, the patterns and the lines of the
  file, and the series of a line chart have lines in the legend. A scatter chart whose
  points have no lines shows points alone. A chart on a slide has no white ground unless it
  asks for one.
- Charts: a series has its trend lines, which go on past its points as far as the file says,
  with their equations and names in the legend, and its error bars. Stock charts have the
  line from the highest price of a day to the lowest one, and the bars from the first price
  to the last one, and other charts their drop lines. A chart with a table of its values
  has it under the plot. None of these was drawn.
- Charts: the points of a scatter chart stand at their two values, with even steps and
  labels on both axes, also on one of powers of ten. They stood side by side at even
  distances, in the order of the file, over their first values as if these were names.
  Bubble charts show the sizes of their bubbles, which were points. Lines lie over the
  axes, and a marker at the edge of the plot is whole.
- Charts: a chart draws all of its groups, such as columns with a line, and each on its own
  axes. A second axis stands at the other side of the plot with its own scale. Only the
  first group was drawn. An axis has its line and the marks of its steps, stands where it
  crosses the other one, and has its labels beside it, under the plot or over it as the
  file says. Labels of categories stood under the plot also where the axis was at 0 above
  it. An axis of dates has room for the days between its points and labels at even steps.
  Gridlines of the categories and those of the smaller steps are drawn. Radar charts have
  the labels of their values, markers and filled outlines.
- Charts: the points of a chart have their labels: the value, the category, the series, the
  percentage of a pie or a text of its own, in the number format and with the separator of
  the file, at the place that it names. Labels round a pie have room beside it, and those of
  thin slices stand apart. There were none. A chart shows its first 2,000 labels. A label
  that takes its text from a cell does not show that text.
- Charts: in a chart of horizontal bars the first series is the lowest bar of each category,
  as in Office. It was the highest. A legend beside such bars, or beside stacked columns or
  areas, lists the series from the bottom up. A 3-D line chart, which is drawn flat, has its
  lines, which showed only where the file gives its ribbons an outline.
- Documents, spreadsheets and presentations: a picture has the colours that its file gives
  it: greyscale, black and white, two tones, more or less brightness and contrast, or one
  colour of it transparent. It had its own colours. The tones can differ from those in
  Office.
- Documents, spreadsheets and presentations: a picture, a shape or a line with a glow,
  with soft edges, with a reflection or with an inner shadow has them. Only its outer shadow
  was drawn. How they fade out can differ from Office. A shape's text stays as it is and is
  not in the reflection, and on a page with more than some 250 such objects the last ones
  have none.
- Documents, spreadsheets and presentations: what a shape draws out of its box, as the tail
  of a callout or, on a slide, a shadow, is there when the page is enlarged so far that the
  box itself is out of view. It was missing then.
- The page in view stays in view when a window or a panel changes the room for the pages and
  they are fitted to it again. It could be the one before.
- Documents and presentations: every preset shape has its own outline, that of the
  standard's definitions, and follows all its adjust values. A hundred of them were
  plain rectangles, among them braces and brackets, banners, scrolls, waves, action
  buttons, line callouts and most flowchart and equation shapes. Many of the rest
  were only near it, such as the curved arrows, the five-pointed star and the
  pentagon. A picture cropped to such a shape is cropped to the same outline.
- Documents, presentations and spreadsheets: the text in an oval, an arrow, a
  triangle, a star or any other shape stands inside its outline, in the rectangle
  that the definition of the shape has for it, which follows the adjust values. It
  was laid out in the whole box around the shape, so its lines could begin and end
  outside of the outline. A shape in a document that fits its text grows until that
  rectangle holds it.
- Presentations: an elbow or a curved connector bends where its adjust values say.
- Documents and presentations: a freeform shape whose points are worked out by
  formulas has its outline. The formulas were not read, so those points stood in
  the top left corner. Each of its paths also has its own fill, lighter or darker
  than the shape's or none, and its own line or none, and an arc of an ellipse
  ends where the file says.
- Documents and presentations: the lighter and darker faces of a cube, a can and a
  bevel are there with a gradient or a pattern as well as with one colour.
- Documents, presentations and spreadsheets: a gradient that runs outwards from a corner
  or from the middle of a shape does so. It ran in a line from the upper left corner to
  the lower right one. One that spreads as a rectangle, or as the shape itself, spreads as
  a circle.
- Pages keep to the zoom that the toolbar shows. After a file that was zoomed, the pages
  of the next one could have the old zoom while the toolbar said 100 %, and choosing
  100 % did nothing. The pages of a spreadsheet that was zoomed as a grid were not zoomed.
  And a fit that was chosen for the pages made the grid tiny when the view changed to it.
- Spreadsheets: a search of the whole workbook gave each match several times,
  once for each sheet and each part of a large sheet. It gives each once.
- Search: the first Enter, or the first click on "next", goes to the first match. It went
  to the second. "Previous" as the first step goes to the last, and typing alone does not
  scroll. `search.next`, and `searchNext()` of the Vue and React adapters, do the same.
- Search ends at 100,000 matches. The search box then shows a `+` after the
  number, and `search:changed` says `truncated`.
- Spreadsheets: a small workbook could use up the memory of the browser, and of
  the whole computer, when it was opened, searched or copied from. What its
  cells have in common is now kept once, however many cells there are, and a
  window full of very long texts no longer holds up the page. New limits come
  with it. A cell shows, finds and copies its first 32,767 characters, the most
  that Excel lets one hold. One copy takes at most a million cells, besides its
  limits of 50,000 rows and 8 MB, and a row that would go past them is left out
  whole. A workbook is laid out on at most 500,000 pages.
- Documents and presentations: a small file could use up the memory of the
  browser, and of the whole computer, or freeze it when it was opened. What
  many places in a file refer to, such as a header, a picture, a link or the
  levels of a list, is now kept once, and a number in a file asks for no more
  than a page can show. New limits come with it, far beyond what a real
  document has. A file whose elements stand more than 256 deep in each other
  does not open, and says so. A presentation shows its first 20,000 slides and
  200,000 objects, and one that lists the same slide thousands of times shows it
  blank once 8 MB of it were read again. A list counts in digits, not letters, past its 2,600th
  item, and the text of a number has at most 255 characters. A section with
  more than 100 columns has one. A table shows its first 1,024 columns. A paragraph has at most 256 tab stops, and a
  link's address 8,192 characters. Text in more than 64 comments at once is
  shaded for 64. A picture of more than 268 megapixels shows as a grey box, and
  where the pictures of a file come to more than 536 megapixels, the largest
  are shown at a lower resolution. A gradient has at most 256 colours, and one of
  a theme 32, as many as a line of a theme has dashes.
- Documents: a long text takes about a third of the memory that it took, and its pages
  come sooner. What the words of a text have in common is now kept once.
- Documents: a small file could still use up the memory of the browser with one very
  long table or paragraph, or hold up the page for minutes with a paragraph of
  very many pieces. A document that is too large for the memory now shows its
  first pages from there too, and says so, where it showed one page or none. A
  paragraph has at most 524,288 words and 4 MB of text, and a document ends
  with one that is longer. An ordinary document that is opened after a very
  large one is shown whole.
- A small file could use up the memory of the browser with millions of empty elements.
  A document or a presentation now opens with at most 8 million elements and 256 MB of
  XML, and a workbook with at most 40 million elements of cells, or 8 million others.
  A larger one does not open, and says so.
- Presentations: a slide with a text of millions of words could hold up the page for
  minutes. A slide now shows the first 262,144 letters of its texts, and its layout and
  its master as many.
- EMF and WMF pictures: a small file with hundreds of them could take many gigabytes, and a
  long document kept each one that was ever shown. Together they now take 1 GB at most.
  Those that were not shown for a while are drawn again when the reader comes back to
  them. Where one page alone has more, the last ones are not sharp.
- Large files open faster in Chrome, the more so the more memory they need. The browser
  is asked for memory in larger steps.
- Charts: a small file could use up the memory of the browser through a chart
  that claims to be larger than it is. A series now has at most 1,048,576
  points, one for each row of a sheet, and the series of a chart together four
  times that.
- Documents: the text of a table cell that the file turns runs up or down the cell, as a
  heading at the side of a table does. It was drawn across, over many short lines, and
  made its row far too high. A row is as high as its other cells and its least height
  make it, and higher where the turned text needs that. Such a text can be selected,
  found and clicked where it stands, East Asian letters stay upright where the file says
  so, and pictures stay upright.
- Documents: the vertical text of a text box or a shape runs up or down it, as its file
  says, in both forms in which Word writes a text box. It was drawn across and cut at
  the foot of a narrow box. Its lines wrap at the height of the box, its margins stay on
  their sides, and search and links find it where it stands.
- Documents: a table with text around it stands where the file puts it, and the
  text goes around it, as in Word. It stood in the text like any other table,
  at the left. One without room on its page goes on over the next pages, and
  the text goes on beside its last part. In a table cell the text goes around it
  too, and in a header or a footer, where a letterhead no longer pushes the
  page's text away for its whole height.
- Documents: a paragraph or a table that goes on over several pages fills each of
  them. Each page ended where the first of them did, too early or too late, if
  the header or footer of that one had another height.
- Documents: where a section ends in mid-page and the next one goes on below it,
  the page keeps the header, footer, page number, and top and bottom margins of
  the first, as in Word, and the next page has those of the second. The shared
  page had those of the second, or of the last one on it, and the text was moved
  for them.
- Documents: an empty paragraph that only ends a section no longer goes below a
  table with text around it that reaches into its line, where it could take a
  page of its own at the end of a document.
- Documents: a table no longer runs through a floating picture, text box or text
  frame that stands where it starts. It goes below that, or beside it if it has
  the room.
- Spreadsheets: columns are as wide as the file says. A stored width was
  widened once more, by 5 pixels, and counted in digits a pixel too wide, so
  that a column of 64 pixels took 78. Fewer columns fitted on the screen and on
  a printed page. Pictures, charts and frozen columns move with them.
- Spreadsheets: widths are counted in digits of the font that the workbook's
  Normal style names, at its size. It was taken to be 11 points.
- Spreadsheets: a plain cell looks as its workbook says. One that names no format
  has the first of the workbook's, with its font and size. Text and borders
  without a colour are black, not grey. Text stands at the foot of its row, or
  at the top or in the middle where the file asks for that. It always stood in
  the middle.
- Spreadsheets: a row or a column that is formatted as a whole shows its colour
  and its borders all the way, on the screen and in print. They were missing
  wherever the file has no cell, for example below the last row with data.
- Spreadsheets: where the pictures and charts of a sheet stand in several parts of
  the file, they lie over each other in the same order each time it is opened, and
  each is the one of its own part. One could show in the place of another.
- Spreadsheets: a range formatted as a table shows its style, on the screen and in
  print. It looked like any other cells.
  - The header, the stripes, the total row, and the first and the last column have their
    colours, their lines and their bold text.
  - The 60 table styles that are built into Excel show in the colours of the workbook's
    theme, and so do its 84 styles for pivot tables, which a table can name too. Those that
    a workbook defines itself show as well, with stripes of more than one row and formats
    for the corner cells.
  - What a cell has of its own goes before the table's style. The stripes go on evenly
    where rows are hidden.
- Spreadsheets: a pivot table shows its style, on the screen and in print. It was a
  block of plain cells.
  - Its header, its subheadings, subtotals and grand totals and its page fields have their
    colours, their lines and their bold text, in the compact, the outline and the tabular
    form. Its stripes go on evenly where rows are hidden.
  - All 84 styles that are built into Excel show, and those that a workbook defines itself.
  - Gridlines run through it in the tabular form only, as in Excel.
  - A small box with a minus or a plus stands in front of each item that has others
    inside, and the labels are moved to the right for it. A click selects the cell and
    does not open or close anything. In print the boxes show only if the file asks for it.
  - A pivot table that Excel has yet to fill does not show.
- Spreadsheets: the header cells of a table with a filter, those of a sheet's own filter
  and the captions of the fields of a pivot table show a small button, with another sign
  where a filter is set. It says that there is a filter and does nothing. It is on the
  screen only, not in print.
- Spreadsheets: conditional formatting shows, on the screen and in print. All kinds of
  rules do, also those that only Excel 2010 and later write:
  - rules that compare a cell with a value or with another cell, that look for a text in
    it, and that are for blank cells or for errors;
  - rules that go by a formula, such as one that colours a whole row by one of its cells,
    or every other row. A formula can read cells of any sheet, also by a name that the
    workbook defines, and use 43 functions, among them `AND`, `IF`, `ISBLANK`, `SEARCH`,
    `MOD`, `ROW` and `TODAY`. `SUM`, `MIN`, `MAX` and `AVERAGE` take a range of cells or a
    column of a table;
  - rules for dates: yesterday, today, tomorrow, the last 7 days, and the last, this or
    the next week or month. They count from the day on which the workbook is opened, and
    a week begins on Sunday;
  - rules for the greatest or the least numbers of a range, so many of them or so many
    percent, and for those above or below its average, also by standard deviations;
  - rules for duplicates and for unique values. Two cells are the same if they read the
    same, whatever the case;
  - colour scales, with two or three colours. Their points, like those of data bars and
    icon sets, can be the least or the greatest number, a given one, a percentage, a
    percentile or a formula;
  - data bars, with a plain or a fading colour, a border, other colours for negative
    numbers, an axis, either direction, and with or without the number;
  - icon sets, all 20 of them, in either order, beside the number or in its place, and
    icons that a rule chooses one by one.
- Spreadsheets: a cell that meets a rule of conditional formatting has its colours, font,
  lines and number format, also where the cell is empty or in a table. The order of the
  rules counts, and so does "Stop If True". This is not as in Excel:
  - A rule does not show if its formula needs a range for anything but those four, one of
    more than 2,048 rows or of whole columns, another part of a table, another file or a
    function that is not among the 43, or if it reads a formula whose result the file does
    not store. A weaker rule does not show in its place, as it could be the wrong one.
  - The icons are plain drawings that mean what Excel's do. They have no shades and no
    outline, and neither they nor the data bars are Excel's to the pixel.
  - In a rule for duplicates a `*` in a cell stands only for itself.
  - A cell is asked for at most 100 rules, the first ones in their order.
  - A search finds a number as the cell's own format writes it, not as that of a rule
    does, and a copy has it so.
- Spreadsheets: sparklines show, the small charts that Excel 2010 and later draw in a cell,
  on the screen and in print. Their cells were empty.
  - All three kinds do: lines, columns, and win and loss. They have the colours of their
    group, also for the first and the last point, the highest, the lowest and negative ones,
    dots on a line, an axis and the weight of the line.
  - Their scale goes by their own numbers, by those of the whole group or by what the file
    says. Points can be placed by dates, and from right to left. What shows for empty cells
    and for hidden rows and columns is as the file says.
  - The numbers can be on any sheet. A sheet reaches to its last sparkline, also where that
    is beside or below all of its cells.
  - A sparkline does not show if its numbers are in another file, if their range has to be
    worked out, or if it reads a formula whose result the file does not store. Nor do those
    that share a scale with it, as that could be the wrong one.
  - How far they stand from the edges of the cell, how wide a column is and which colour a
    point has that is, say, both the first and the highest were not compared with Excel.
- Spreadsheets: the grid and the printed pages begin at A1, as in Excel. They began
  at the first row and the first column that the file writes, so the empty ones
  before them were missing, and in print also what pictures, charts and shapes have
  there. Where more than 1,000 empty pages would come first, the pages begin with
  the first that has something on it.
- Spreadsheets: where a workbook says which areas of a sheet are printed, the Pages view
  shows these alone, each from a page of its own on, and the rows and columns that it
  repeats on every page are on every page. All of the sheet was there, and its headings
  on the first page only. An area that a formula works out, as with `OFFSET`, does not
  count. The Grid view shows the whole sheet, as before.
- Spreadsheets: the pages of a sheet have the paper that its file asks for: its size,
  upright or on its side, and its margins. Every page was Letter, upright, with margins of
  an inch. Each sheet of a workbook has its own, and "fit width" and "fit page" go by that of
  the sheet that shows: a fit is worked out again for the next sheet, and a zoom that was set
  by hand stays. Paper with a number that the standard gives no size for is Letter.
- Spreadsheets: the pages of a sheet have the scale that its file asks for, or the one at
  which it goes on so many pages, as with "Fit to" in Excel. They end where a break was put
  by hand, go down first or over first, and can be in the middle of the paper. The cells
  were always in their full size, and a page ended only where it was full. A sheet that is
  made to fit is never larger than that, and its breaks do not count.
- Spreadsheets: cells that are empty and that only have a font or a number format ask for no
  pages any more, and do not make the pages smaller of a sheet that is made to fit. A text that
  is longer than the last column goes on up to the margin. It was cut off at the column.
- Spreadsheets: pages have gridlines and the headings of rows and columns only where the
  file has them printed, as in Excel. Every page had both. Most files print neither.
- Spreadsheets: the sheet that shows can be printed, as its Pages view shows it. `print()`
  refused workbooks, and the toolbar had no button for them. More than 1,000 pages are
  printed in parts only, by the options `from` and `to`.
- Spreadsheets: the Pages view keeps the cells within the margins of each page. A page was
  filled as if it had none, so that its last rows and columns ran off the paper and were on
  no page at all. A large sheet has more pages now.
- Spreadsheets: the headers and footers of a sheet show in the Pages view, with the fonts,
  sizes and colours of their file, the number of the page and of all pages, the names of the
  sheet and the file, and the date and the time at which the workbook was opened. The first
  page and the even ones can have others, and pages can begin with another number than 1.
  Pictures in them, such as watermarks, lie below the cells. An app that opens a workbook from
  its bytes says the name of the file as the second argument of `load`.
- Spreadsheets: coloured cells next to each other show no thin lines between
  them or along their edges, at any zoom and wherever the sheet is scrolled to.
  Gridlines, borders and the frames of merged cells are sharp there too, and
  medium and thick borders close their corners.
- Spreadsheets: a cell with the format "wrap text" breaks its text into lines
  inside the cell, and so does one whose text is justified or distributed. The
  text ran over the cells next to it, or was cut off there. The lines are as far
  apart as rows of one line, and closer in a cell that has less room. Lines that
  have no room at all are cut off at the cell.
- Spreadsheets: a single line of text that is distributed from top to bottom stands in
  the middle of its cell. It stood at the top.
- Spreadsheets: a row that has no height in the file is as high as its text needs,
  for lines that wrap and for a larger font, as in Excel. Many programs write no
  heights. Such rows all had the default height, and most of a longer text was
  not to be seen. The sheet prints on more pages then. A row with a height of its
  own keeps it.
- Spreadsheets: a hidden row without cells takes no room in print either. It was
  printed as an empty one.
- Spreadsheets: a title merged over empty columns has its whole width in the grid,
  and stands in the middle of it. It was cut off after the last column with a
  cell of its own. The same goes for rows, and one can scroll to the end of both.
- Spreadsheets: a box around a merged title has all four sides, on the screen and
  in print. The right and the lower side were missing where the file has them on
  the last cells of the title, as Excel writes them. No gridline runs through a
  merged cell that has no format or stands where the file has no cells, and such a
  one has the colour of its row or its column. A long text next to a merged cell
  ends there in all of its rows.
- Spreadsheets: a merged cell that a page break cuts continues on the next page,
  with its colour and its box. The rest of it was blank. Its text stays on the page
  where it begins.
- Spreadsheets: the Pages view shows the pages. It was blank with the default
  settings, where a worker lays the workbook out.
- Spreadsheets: scrolling and searching a sheet with very many merged cells is
  fast. Each step took longer the more of them there were in the whole sheet.
- Spreadsheets: a sheet called "R&D" reads so on its tab and in the matches of a
  search, and shows its pictures and charts. The tab read "R&amp;D", and they
  were missing. The same went for quotes, "<" and ">" in a name.
- Spreadsheets: a long text that runs over the empty cells beside it leaves them
  their colour and the borders above and below it. It painted them over, in white or
  in the colour of its own cell.
- Spreadsheets: no border goes down through such a text, as in Excel: the right
  border of its cell shows only where the text does not cross it.
- Spreadsheets: a long text stops at a cell whose formula gives an empty text, and at
  one that holds an empty text, as in Excel. It ran on over them.
- Spreadsheets: a text that its cell turns upright stands so, on the screen and in
  print, whether it reads upwards or downwards. It was drawn level, over the cells
  beside it, and a number was made tiny. Such a text wraps by the height of its cell
  and is cut at it, a number that is longer than its cell is high shows as `####`,
  and a row without a height of its own is as high as its turned text is long. Text
  and numbers without an alignment stand at the side where Excel puts them, the right
  one if they read upwards.
- Spreadsheets: a text that its cell slants, by any angle up or down, is slanted. It was
  drawn level, so the headings of narrow columns ran over each other. Such a text runs
  over the cells beside it, empty or not, with no gridlines between them, and is cut at
  its row. A row without a height of its own is as high as that needs. A cell that has a
  border as well slants with its text, as in Excel: its lines and its fill lean over the
  cells beside it, on the screen and in print, and the text stands between the lines. A
  fill without a border stays upright.
- Spreadsheets: a text whose cell puts its letters below each other is drawn so, centred
  over each other. It was drawn level, over the cells beside it, and a number was made
  tiny. A letter with an accent is one, and so is an emoji of several parts. In a cell
  that wraps, each line is a column, and what the row has no room for goes on in the next
  one. A row without a height of its own has room for all of them.
- Spreadsheets: "shrink to fit" makes a text smaller until it has room in its cell.
  Only numbers became smaller, and a text ran over the cells next to it.
- Spreadsheets and charts: numbers show as their format asks in many more
  cases. Accounting formats printed their own signs, `_($* 1,234.50_)`. In a cell
  the `$` now stands at the left edge and the digits at the right, and those of
  `(1,234.50)` are below those of `1,234.50`. A format can fill a cell with dots
  or dashes, too, and colour a number: `[Red]` for negative ones, or `[Color 10]`
  from the workbook's palette, whatever the colour of the font. A copy, a search
  and the labels of a chart have ` $1,234.50 `, and no colour. Also right now: the built-in currency and accounting
  formats, currency signs such as `[$€-407]`, conditions such as `[>=1000]`,
  thousands shown as `13K`, digits set in groups as in a phone number, optional
  digits (`#.##`), hidden zeros, and text formats such as `"Bob "@`.
- Spreadsheets and charts: durations, times, fractions and exponents show as in
  Excel. 1.5 days as `[h]:mm` is `36:00`, and it was `[12]:00`. Minutes are no
  longer taken for months in `mm:ss`. 5.25 as `# ?/?` is `5 1/4`, with the
  fractions of a column below each other, and `0.00E+00` and `##0.0E+0` have their
  exponents.
  Also right now: tenths of a second, `4:33 P`, `mmmmm` for the first letter of a
  month, the long date of the system, and dates in the built-in formats 27 to 36
  and 50 to 58, which showed as a number.
- Spreadsheets and charts: dates in a workbook with the 1904 date system, as Excel
  for Mac made them for long, are right. They were four years and a day early.
- Spreadsheets and charts: a negative number that rounds to zero is `0`, not `-0`.
- Spreadsheets: underlined, struck out, raised and lowered text in a cell looks
  so, a link among it. All four underlines are there: single, double, and the two
  for accounting, which stand below the letters. Under a text these two are as wide
  as the cell.
- Spreadsheets: a text whose words have fonts of their own shows them: one word red, one
  bold, one larger, one struck out or raised. All of it was in the font of its cell. It
  wraps, shrinks, turns and runs over empty cells as other texts do. A row without a
  height of its own has room for a large word, and for a raised one. The page asks for
  the fonts of such words too. A text that fills its cell over and over, or that a number
  format writes, is in one font, as in Excel.
- Charts: an axis whose number format has quoted text, such as `"$"#,##0`, shows
  it. Its labels read `$&quot`.
- Spreadsheets: a number that is wider than its cell no longer loses digits or
  runs into the next one. It showed its last digits, which read as another number.
  A plain number now has as many decimals as fit, or an exponent. A number, a date
  or a time with a format of its own shows in full or as `####`, and so do `TRUE`
  and errors. A copy, a search and the formula bar have the whole number.
- Spreadsheets: a plain number has at most 11 characters, as in Excel: 0.1+0.2
  shows `0.3` and not `0.30000000000000004`, and a very large one `1E+20`. The
  formula bar shows 15 digits.
- Spreadsheets: a date before 1900 or after 9999 shows as `####`. It showed as a
  wrong day, or as a number. In the 1904 date system a negative one shows with a
  minus, as in Excel.
- Spreadsheets: indented cells are indented, so a list of rows shows which belong
  under which. The indent takes its room from the text or the number: it wraps
  sooner, and its row is higher then.
- Spreadsheets: a title "centered across selection" stands in the middle of its
  empty cells, with no gridlines between them. It stood in the middle of its first
  cell. A value whose cell is to be filled with it repeats as often as it fits.
- Spreadsheets: dashed, dotted, dash-dot, hair and double borders look so, on the
  screen and in print. They were all solid lines, so a total had one thick line
  under it, not two thin ones. Diagonal lines through a cell or a merged cell show
  as well. Dashes keep their place while the sheet scrolls.
- Spreadsheets: a cell with a pattern for its fill shows the pattern, stripes, a
  grid or dots in the colours that the file names. It showed nothing. A cell with a
  gradient has that. One that goes out from the middle of the cell is drawn in the
  one colour between its own.
- Spreadsheets: a text shows as a text where the file writes some of its characters
  as codes. A cell with a line break could read `one_x000D__x000A_two`. A text loses
  blanks at its ends that the file does not ask to keep, as in Excel.
- Spreadsheets: workbooks saved as "Strict Open XML" open. They were refused. Their
  dates, which such a file writes out as text, show in the format of their cells.
- Spreadsheets: a cell has its own format where a program wrote some formats of the
  workbook in two versions, for newer and for older readers. It had that of another cell.
- Spreadsheets: a workbook whose styles or shared texts cannot be read shows without them.
  It was refused.
- Spreadsheets: cells and rows for which the file does not say where they are show
  after the one before them, as in Excel. Such cells were missing, and a sheet with
  only such rows printed as an empty page.
- Spreadsheets: a colour that the file asks for lighter or darker is so, for text,
  fills and borders. This was only done for the colours of the theme. A cell filled
  with the automatic colour is white and hides the gridlines, as in Excel.
- Spreadsheets: where two cells next to each other ask for different borders, the
  wider one shows, whichever of them has it, as in Excel. It was the one that was
  drawn last. Borders of any two widths meet without a notch.
- Spreadsheets: a workbook opens on the sheet that it was saved on. It opened on
  the first one. It also stays on its sheet when fonts arrive late, and an app can
  ask for a sheet as soon as the file is loaded: it had to wait for the last page.
- Spreadsheets: a chart sheet has its tab, its colour and its place among the others.
  It was missing, so that such a workbook could open on the wrong sheet, or not at all.
  As in Excel, its chart is as large as the printed page inside its margins, in the grid
  view in the middle of the window, and it can be selected and copied. The sheets after
  it have higher numbers than before. The zoom is the reader's, also where the file asks
  for a chart as large as the window.
- Print: a page that has another shape than the first one, such as a standing page after
  one that lies on its side, is made smaller to fit the paper. It ran on over a second page.
- Spreadsheets: a sheet that the author has hidden has no tab, and a search of the
  whole workbook leaves it out, as it does hidden rows and columns. An app can still
  open such a sheet. It has a tab while it is shown.
- Spreadsheets: tabs have the colours that the author gave them, as a strip below
  the name.
- Spreadsheets: a sheet whose zeros are switched off shows none, on the screen and
  in print. A copy, a search and the formula bar still have the 0.
- Spreadsheets: a sheet whose row and column headings are switched off shows none
  in the grid.
- Spreadsheets: shapes, lines and groups are drawn, on the screen and in print, with
  the fills, lines and shadows of their file or theme. A sheet showed only its
  pictures and charts. All of them lie on each other in the order of the file: charts
  covered every picture. A click selects the picture or the chart that lies on top, and
  the cell where that is a filled shape. One sheet has at most 100,000 of these objects,
  and one view of it shows the topmost 10,000.
- Spreadsheets: the text in shapes and text boxes shows, on the screen and in print, in
  the fonts, sizes and colours of its file or theme, with its line breaks, bullets,
  fields and the lines under and through it. It turns with its shape or stands upright,
  and one that is too large for its shape runs over it or is cut at it, as the file
  says. Lines, paragraphs and letters stand as far apart as the file says, with its tabs,
  capitals and raised letters. A text has at most 32,767 letters, and a view of the sheet
  shows those of the topmost 65,536.
- Spreadsheets: a search finds the text in shapes and text boxes too, marks the words and
  goes to them. A shape is one match, as a cell is, and comes before the cell that it is
  found in. What the author hid is not found, nor is the text in charts.
- Spreadsheets: a search goes to a match on another sheet; it opened the sheet and stayed
  where that was left. In the view of pages it goes to the match as well: after a sheet of
  several pages it looked for the cell on another sheet, and showed the top of a page.
- Spreadsheets: links work. A click on a cell, a shape, a picture or words in a shape that
  have a link opens it in a new tab, or goes to the cells or the defined name in the
  workbook that it leads to: their sheet shows, and they are selected and in view. The
  pointer is a hand over a link, in the grid and on the pages. The click selects the cell
  or the picture as well, and a drag only selects. As in documents, only web, mail and
  telephone links open; one to a file, to a hidden sheet or to a name that is not there is
  no link. The formula `HYPERLINK` makes a link too, if it is all of the formula of its cell
  and its address can be worked out here. Not yet: the tip of a link.
- Spreadsheets: a picture in the grid can be selected and copied, as charts and the pictures
  of documents and slides can, also one in a group. A click on it selected the cell below. A
  flavor for the clipboard gets the kind `sml-object-image` for it. Not yet: a picture or a
  chart in the view of pages.
- Documents, spreadsheets and presentations: the line around a selected picture is around
  that one alone. Where a file shows the same picture several times, it was around all of
  them, in a document on every page.
- The toolbar says "Copied the picture" or "Copied the chart" after such a copy. It said
  "Copied 0 chars". In worker mode a copy of a chart has only its numbers, and it says so.
- Presentations: each slide has the colours and the fonts of its own theme. Where a deck
  has more than one, as one that was put together from others, all slides had those of a
  single theme, and which one it was could change each time the deck was opened. A slide
  or a layout that swaps its light and dark colours has them swapped, and a chart has the
  colours of the slide that it is on.
- Presentations: many decks that did not open now do, among them those saved as "Strict
  Open XML". A single slide or object that could not be read kept the whole deck from
  opening. Such an object is left out now, and such a slide is blank and keeps its number;
  the console of the browser says how many there are. A deck that lost the list of its
  slides shows them by their numbers.
- Presentations: a picture fills the shape or the background of the slide that it is for,
  and the members of a group that take the fill of their group have it. Nothing was there.
  A picture that repeats as tiles is stretched. The pictures and links in a diagram are its
  own; it could show those of the slide.
- Presentations: the objects of a slide lie over each other as in PowerPoint. All pictures
  lay under all shapes, those under all lines, and tables and charts on top, so that a
  photo could hide behind the box it should cover. A click, a link and a selection go by
  the same order: words over a picture can be selected, and a filled shape or a picture
  covers what is under it. A search goes through the objects in this order, too.
- Presentations: a slide shows what its layout and its master draw on it: logos, bands,
  lines and texts, with the number of the slide where the template has it in a text of its
  own, and none of it where the slide hides the graphics of the background. Only the
  background and the texts of the slide itself were there. A click, a search and a copy pass
  over the template.
- Presentations: pictures, lines and tables in a group show, moved, scaled, turned and
  mirrored with it. They were missing. Objects that the author hid no longer show.
- Presentations: an equation, a workbook or another embedded object shows the picture that
  the file has of it. Nothing was there. An object does not open.
- Presentations: EMF and WMF pictures are drawn, also where one fills a shape or the
  background, and are as sharp as the zoom asks for. A placeholder stood in their place.
- Presentations: the text in a diagram stands where its shape has room for it, and upright
  where the shape is turned.
- Documents, presentations and spreadsheets: a text that is drawn after a chart stands in
  its place. The first lines after one could stand too high, or too far to the left.
- Documents and spreadsheets: an EMF or WMF picture that fills a shape is drawn. A
  placeholder stood in its place. A picture that cannot be drawn fills nothing now, and
  what is under the shape can be read.
- Presentations: a shape, a line or a background that takes its look from a style of the
  theme has that look: the gradient or the picture, in tones of a colour where the theme
  asks for them, the width and the dashes of the line, and the shadow. A shape had one
  plain colour and no shadow, a line had the width that Office gives it, and such a
  background was white.
- Presentations: the fonts of the text in tables are loaded, so it no longer stands in
  another font than the same text in a shape.
- Presentations: a table looks as its style says, also where the file only names one that
  PowerPoint has built in, as decks that other programs write do. Such a table had no
  colours and no lines. The background of a table, the lines between its cells, the fonts
  and the theme colours of its style are there as well. Not yet: the built-in styles other
  than Medium Style 2, Light Style 2, Themed Style 1 and 2 and the table grid, which stay
  plain where the file does not define them.
- Presentations: a row of a table is as high as its text needs, and those below it move
  down. The text ran over them. A cell after merged ones stands in its own column. A cell
  can have a gradient, a pattern or a picture, diagonal and double lines, and a text that
  runs up or down, and one that says it has no fill or no line has none. A table that runs
  from right to left has its first column at the right.
- Presentations: a text looks as the layout and the master of its slide say where it says
  nothing itself. Its colour, its alignment, italic letters and where it stands in its box
  came out plain before, and so did the fill and the outline of the placeholder that it is
  in. Where a layout has two texts, each slide takes the one that it means. A
  picture in a placeholder without a place of its own is no longer missing.
- Presentations: text boxes, shapes and tables have the font, the size and the colour that
  the presentation has for them, and a shape the text colour of its style, such as white on
  a blue box. Links have the colour that the theme gives them. A text has a bullet only
  where something gives it one.
- Presentations: the lines of a text stand where PowerPoint has them. They have the height
  that it gives them, the share of it that the file asks for and the space between
  paragraphs, and a text that PowerPoint shrank to its box is that small here too. Line
  breaks and blank paragraphs show; the first were left out, and the second took no room.
  So do lines under and through letters, capitals, raised and lowered letters, letters that
  stand further apart or closer together, tabs, and the number of the slide. Text that runs
  up or down its box does so. One that is too high runs over its box where PowerPoint lets
  it.
- Presentations and spreadsheets: a word in a shape that is wider than its box goes on in
  the next line, broken between two letters. It ran out of the box. Justified and
  distributed lines reach from one side to the other, and a tab holds what follows it by
  its right end, its middle or its decimal sign where the file says so. A text in columns
  fills one after the other. Hebrew and Arabic text runs from right to left, on its own and
  between English words. A paragraph that is set so begins at the right, with its bullet,
  its indents and its tabs. A click, a selection and a search find the letters where they
  stand, and a copy has them in the order in which they are read. In vertical text the
  East Asian letters stand upright, and in stacked text all letters stand below each other.
  Highlighted words have their colour behind them, and small letters beside large ones stand
  at their top, their middle or their foot where the file says so. All of this holds for
  the text of tables on slides too, but for the columns, which a cell cannot have.
- Presentations: bullets have their own sign, size and colour, and stand at their distance
  from the text. Signs of Wingdings and Symbol show as those signs, in the text too. The
  numbers of a list go on after a blank paragraph and begin again where a new list does.
- Presentations: a copy has the line breaks, the list with its numbers, the links and the
  lines under and through the letters. A part of a turned or shrunk text is selected where
  it is shown.
- Documents and presentations: an EMF or WMF picture can be copied. It goes to the clipboard as
  a PNG of what the page shows, four times as sharp, and clear where the picture draws
  nothing. The viewer said "Copy failed". A picture that the document gives other colours, such
  as grey or two tones, is copied in them, cut and turned as it is shown. It was copied as its
  file has it.
- Print waits for the pictures of each page. An EMF or WMF picture on a page that was not on
  the screen before came out as a grey box, and so could any picture right after a document
  was opened.
- The viewer is at rest while nobody uses it. The picture for loading went on moving, unseen,
  behind every open document, and the browser computed it anew in every frame.
- Presentations: links on shapes, pictures and words work, those to a web or mail address
  and those to another slide. Links that run a program or a macro do nothing.
- A drag that ends on a link no longer follows it, nor does the second click of a double
  click, and the pointer is no hand over a link that is refused.
- Documents: a web address with several parts after its `?` opens as it was written. The
  `&` between them reached the browser as `&amp;`.
- Spreadsheets: notes and comments can be read. A cell that has one has a mark in its
  upper right corner, red for a note and violet for a thread of comments. A box beside
  the cell shows who wrote what while the pointer is over the cell, and after a tap; it
  closes with Escape. The comments panel has all of them with their answers, and a click
  on one goes to its cell. Nothing told that they are there.
- Spreadsheets: a note that its author lets show at all times has its box on the sheet,
  where the file puts it, in its colours and with the fonts of its text. What the box has
  no room for is cut off; the comments panel has all of it. On paper such boxes are only if
  the page setup of the sheet asks for them where they lie. They did not show.
- Spreadsheets: EMF and WMF pictures are drawn, on the grid and on paper, and are as sharp as
  the zoom asks for. A placeholder stood in their place.
- Spreadsheets: the picture of an embedded object, such as a document or another workbook,
  shows where the object lies, and so does that of an ActiveX control. Nothing was there.
  An object does not open.
- Spreadsheets: form controls show: check boxes, option buttons, drop-downs, lists,
  buttons, labels, group boxes, spinners and scroll bars, each in the state that the file
  has, with its caption and, in a list, the texts of its cells. They cannot be used, and
  no macro runs. They were missing.
- The comments panel can be used with the keyboard: Tab goes to a comment and Enter to its
  place, and Tab goes on from there. A panel that is closed no longer takes part in this.
  The comment that was chosen last has its frame, which never showed, and a panel with
  thousands of comments opens at once. A sheet stands beside the open panel and not under
  it where there is room.
- Spreadsheets: a picture or chart that the author hid does not show, and one that is
  not to be printed is not on a page. One that lies at a point of the sheet, not at a
  cell, shows. Pictures in a group stand at their places in it; there was one, over
  the whole group.
- Spreadsheets: a picture or chart that the file places further than its cell reaches
  ends at the edge of that cell, as in Excel. It went on over the next ones, so one on
  a hidden row or column, or on one that was made smaller, was too large or too far
  down.
- Spreadsheets: pictures and charts show in a workbook that some programs write
  with a prefix before each name in the file (`<x:sheet>`).
- Spreadsheets and charts: 1.005 with two decimals is 1.01, as on paper, not
  1.00, and numbers beyond 19 digits are no longer cut to 9223372036854775807.
- Documents: search finds the text of footnotes and endnotes too. A match there
  is marked and scrolled to like any other.
- Documents: the text of footnotes and endnotes can be selected and copied, a
  note's number with it. A selection stays in the text it starts in, so a drag
  from the text into a note marks no text of the note, or the other way round. A
  note on two pages is copied whole.
- Documents: endnotes stand after the text of the document, or of their section
  if the file asks for that, and go on over as many pages as they need, as in
  Word. They stood at the foot of the page that refers to them, with its
  footnotes. A file can also ask for none.
- Documents: the footnotes of a section in columns stand in columns too, and the
  text ends above them, as in Word. They stood across the page, over the last
  lines of each column. In a file from before Word 2013 each stands in the column
  that refers to it, and a continuous section break below a footnote starts a new
  page, as in Word.
- Documents: a picture, a chart or a link in a footnote or endnote is the one its
  own part of the file names. Such a picture showed as an empty frame, or as one
  of the text's pictures, and a link could go where one of the text's links goes.
  A link in a footnote can be clicked.
- Documents: a footnote that has too little room on its page goes on at the foot
  of the next one, as in Word. It ran up over the text, or off the page.
- Documents: the text of a page ends above its footnotes, as in Word, and a line
  whose note has no room goes on to the next page with it. The last lines of a
  page ran on under the notes.
- Documents: footnotes that a file sets right under the text stand there. They
  stood at the foot of the page.
- Documents: a footnote stands on the page of the line that refers to it. It
  stood on the page its paragraph ended on.
- Documents: footnotes and endnotes that a table refers to are shown. They were
  missing.
- Documents: the line above the footnotes is the one the file sets, with its
  alignment, its spacing and any text it has, as in Word. It was always the
  same line at the left.
- Documents: the number of a heading that carries several bookmarks or comments
  is as large and bold as the heading. It was small and light.
- Documents: a table that is wider than its text box shows its outer borders,
  as in Word. They were cut off at the sides of the box.
- Text in Arial Black is bold where that font is not at hand. It was shown in
  a regular weight.
- Documents: text that is taller than the shape it is centred in starts at the
  top of the shape, as in Word. Its first line was cut off.
- Documents: on lines of a least height, the room that adds is above the text,
  as in Word. It was below.
- Documents: lighter and darker shades of a theme colour, in fills, text and
  borders, are the colours Word shows. They came out greyer.
- Documents: text on lines of an exact height stands four fifths of the way
  down its line, as Word sets it. It stood by its size alone, so small text was
  too high on a tall line, and large text, a drop cap's letter too, ran into the
  line below.
- Documents: a drop cap, the large first letter of a paragraph, stands beside
  the first lines of its paragraph, or in the margin beside them. It stood
  above the paragraph on a line of its own.
- Documents: text that a file sets in a frame, such as the title of a paper, a
  note in the margin or an address on a letter, stands where the file puts it,
  with the text beside it or below it. It stood at the left, on lines of its
  own among the rest. It is found, selected and copied as before.
- Documents: a page number that Word sets at the right or in the middle of a
  header or footer stands there, on the same line as the text beside it. It is
  in a text frame, and so is other text that a file gives a place of its own
  there; all of it stood at the left, on lines of its own, and made the header
  or footer taller.
- Documents: the text boxes, shapes, lines and pictures in a legacy (VML) group are
  drawn, each at its place in it, and turned and flipped with it. Their text is found by a
  search, and a group that floats keeps the text of the page off. A group was an empty
  room in its line, and one that floats was missing. What is not drawn outside a group,
  such as a freeform or a bent connector, is not drawn in one.
- Documents: numbers at a decimal tab stand with their decimal signs below each other
  where a comma or a full stop parts the thousands too, as they do on slides. 1,234.56
  stood by its comma, three digits too far right, and 1,234 as if it were a fraction.
- Documents: text that does not fit in a text box goes on in the text box
  linked to it, and from there in the next one, as in Word: on the page, in a
  group, in a table, and in headers and footers. The boxes that continue the
  text were empty, and what the first one had no room for was not shown.
- Documents: a line is as tall as its font has it where the file names no line
  spacing, as in Word. It was at least 13.2 points tall there, and a fifth
  taller than its letters, so that small text stood far apart and a document
  could take more pages.
- Documents: an equation draws every character its file holds. A "<", ">" or
  "&", and any character the file gives by its number, was left out of its
  text, and read wrong as a bracket or an operator sign.
- Documents: letters in an equation take the alphabet set for them, such as
  double-struck, script or Fraktur, and are upright, bold or bold italic where
  the file says so, those of a function's name too; all were drawn in the usual
  italic, and such names upright. Greek letters take the same styles, the usual
  italic included, and so do the partial differential and the nabla; they were
  always upright. A fraction set without a bar has none.
- Documents: a minus in an equation is drawn as a minus sign, as long as a plus.
  Files hold a hyphen for it, and a hyphen is what was drawn.
- Documents: an equation has space around its operators: around "+" and "=",
  after a comma, and beside a fraction, a tall bracket and the name of a
  function. There was none unless the file held blanks. A sign stands close to
  its number, and operators in a superscript or subscript stand close, as in
  Word. What follows a slanted letter, such as a bracket or a superscript, is
  clear of it, and there is a little space after a superscript or subscript.
  An operator in a box, or in a phantom, has this space only where the file says
  that it counts as one, and a differential has a little before it.
- Documents: an equation on a line of its own stands where the equation says,
  or else where the document's equation settings do, which center it unless
  they say otherwise. The alignment of its paragraph, such as left or
  justified, moved it to the side, and left and right set on the equation were
  not read, nor were the margins that a document can set for its equations. It
  can turn these settings off, and then the paragraph's alignment counts. Text
  that shares a paragraph with such an equation keeps the paragraph's
  alignment; it was centered too. The indent of a paragraph's first line does
  not move an equation that has the line to itself.
- Documents: a line break in an equation starts a new line; the equation went
  on beside it. One at the end of a paragraph leaves an empty line, as in Word.
  The lines are set as the file asks: centered as one block with their starts
  below one another, or each at the left, at the right or in the middle.
- Documents: an equation wider than its line goes on on the next one, as in
  Word. It breaks at an operator, inside brackets and after a sum too. The
  operator starts the next line, or ends this one or is on both where the
  document asks for that. An equals sign or an arrow is preferred to a plus, a
  plus to a times sign or a slash, and any of them outside brackets to one
  inside, if it is not near the start of the line. The equation ran off the
  edge of the page, and a centered one at both sides. The further lines of an
  equation that has its lines to itself are indented by an inch, or as the
  document asks, but not in a cell or a column too narrow for that; and one in
  a line of text begins on that line. What the file sets in a box stays on one
  line unless the box allows breaks. What holds no operator to break at starts
  at the line's left edge.
- Documents: a line that the author broke off an equation starts below the start
  of the one before it, or below the operator the file names, and lines with an
  alignment mark stand with those marks below one another. The first went on
  beside the line before it, and the marks did nothing.
- Documents: the rows of a matrix and of equations set one over another are as
  far apart as in Word, one line where the file asks for no more, and one and a
  half, two or any other number where it does. They were too far apart, and
  asking changed nothing. The first or the last row stands on the line of the
  text beside it where the file says so.
- Documents: the columns of a matrix are as far apart as in Word, or as the file
  asks, and at least as wide as it asks; they were too close. Each is aligned at
  its left, at its right or in the middle. A cell with nothing in it shows a
  dotted square, as in Word, unless the matrix hides them.
- Documents: equations set one over another line up where the file marks them,
  such as at their equals signs, in one column or several; each was centered by
  itself. Those set to fill the line are spread over it, as far as the page,
  column or table cell goes.
- Documents: a tab to a centered or right stop lines up what follows it on its
  own line. What came after a line break counted too, and moved the text or the
  equation at the stop to the left.
- Documents: the parts of an equation stand where its font says they do, by the
  ink of their letters: fractions, scripts and limits are closer, an operator
  and its brackets are centred on the bar of a fraction beside them, the limits
  of an integral stand at its top and its foot, the bar of a root meets its
  sign, the bar of a fraction is as wide as the wider part, and an accent is
  just over its letter. A line with an equation is as high as that needs, and
  no lower than a line of text in the size of its largest letters, as in Word.
  It was too high for most, and parts of some ran into each other.
- Documents: a fraction is of the kind and the size its file asks for. A linear
  one is on one line, with a slash, and a skewed one leans over a slash; both
  were stacked, with a bar. In a line of text the parts of a stacked fraction
  are as small as a superscript, as the format's own examples print them; they
  were at the full size. A document can ask for that in the equations on lines
  of their own too.
- Documents: a sum, an integral or another such operator is as large as its
  place calls for. In a line of text and in a part of a fraction it is a letter
  of its line, with its limits at its right, as in Word; it was large there, and
  a sum had them over and under it. In an equation on a line of its own the
  limits stand where the file puts them, or else where the document's equation
  settings do. The lower limit of an integral is at its foot, not under its
  head. An operator that is to grow is as tall as what it stands before, and a
  limit the file hides is not drawn.
- Documents: a bracket, separator or accent that an equation gives as no
  character is not drawn; the usual one was. Where the file names no
  separator, a vertical line stands between the parts of a bracket, as the
  format defines, not a comma, and an empty part counts. A part of an
  equation that holds nothing draws nothing; some drew marks such as "^".
- Documents: the objects of an equation look as the file asks. A bar is over or
  under its base, and under it where the file does not say, as in Word. So is a
  brace or an arrow, which can also stand on the line itself with a small base
  over or under it. A box around an equation has the edges the file names, not
  always all four, and the strikes through it. Brackets that are not to grow
  stay small, the degree of a root that is to be hidden is, and a phantom is
  drawn unless the file hides it, with the height and the width the file leaves
  it.
- Documents: the parts of an equation have the colour and the size the file gives
  them, and so do the brackets, bars and signs around them; all were drawn as
  the text of the paragraph, and bars and lines in black. Normal text in an
  equation is in its own font, else in that of the paragraph, as in Word, not
  in the math font, and so are characters the math font lacks, such as Chinese.
  On a dark background an equation is white, as text is.
- Documents: a file whose equations or shapes nest without end no longer
  crashes the page. An equation nested more than 64 deep is left out, and so
  is markup of any kind that nests past 256 levels.
- Documents: search finds Hebrew and Arabic text of more than one word, and
  text in two directions, in the order it reads; it looked for the words in
  the order a line draws them. A match on part of a Hebrew or Arabic word is
  marked over the letters it matches; it was marked as far from the word's
  other end.
- Documents: an Arabic word in DejaVu Sans with a ligature or a vowel mark in
  it is drawn from the right, its letters joined; it was drawn letter by
  letter from the left. Selecting part of a Hebrew or Arabic word in that font
  covers the letters selected, not as many at the word's other end.
- Documents: the underline and the strikethrough of a line of Hebrew or Arabic
  reach the first letter at its right; they ended a space short of it.
- Documents: a right-to-left mark (U+200F) in a left-to-right line orders the
  numbers and punctuation around it from the right, as the Unicode algorithm
  does, with no Hebrew or Arabic in the line too; there it did nothing.
- Documents: the medium and high kashida settings lengthen one join between
  the letters of each Arabic word, by one and by two and a quarter kashidas
  of its font, as Word does. A line is broken with its words that long, so it
  may hold fewer of them, and its spaces fill the rest; a paragraph's last
  line has no kashida. Justified text and the low kashida setting widen the
  spaces only, as in Word. Selection covers a lengthened word, and search and
  copied text do not see the lengthening. A font with no kashida keeps its
  words as they are.
- Documents: text marked right-to-left or complex-script is set in its
  complex-script font throughout, as the format defines: its Latin letters,
  as Word sets them, and its digits, punctuation and spaces. The viewer
  loads that font for such text. Only its Hebrew, Arabic, East Asian and
  similar letters took the font. What the font does not have is set in the
  text's other font.
- Documents: text not wholly in Latin, Greek or Cyrillic letters, such as
  Hebrew, Arabic, East Asian text or a word mixing Latin and Hebrew letters,
  keeps its ligatures whatever the document's ligature setting, and is
  measured with them as it is drawn. Unless marked complex-script or set in
  a bundled face, such text was drawn with its ligatures and measured
  without them. A list number follows the same rule by its own characters;
  before such text it had ligatures the document did not ask for.
- Documents: text inside a direction element is embedded or overridden in
  its direction, as RLE, LRE, RLO or LRO would set it: a quote embedded
  right to left keeps its left-to-right words inside it, and overridden text
  is drawn in the order it names whatever its letters. A run marked
  right-to-left sets its spaces and punctuation right to left, numbers
  excepted. Text whose characters take two directions is drawn in two
  pieces: "1." before Hebrew in a right-to-left paragraph reads "1." from
  the right, and the period closing Latin text in a right-to-left paragraph
  stands at the line's left end. Punctuation and spaces between
  right-to-left words are drawn in their order, a period against the word
  it ends. These elements were read as plain text, and such pieces were
  drawn in one direction.
- Documents: Hebrew and Arabic set in a font that has no letters for them,
  such as Calibri, are measured and drawn in a bundled face that has them,
  Arimo for Hebrew and Noto Sans Arabic for Arabic, which the viewer now
  loads for such text. They were measured by an estimate and drawn in the
  browser's own fallback. A word with characters that face does not have,
  such as an Arabic word in parentheses or one beside Latin letters, takes
  each part from a font that has it, and stays one word.
- Documents: text in the theme's complex-script fonts takes the face the
  theme gives the document's complex-script language, such as its Hebrew or
  Arabic face, else the theme's complex-script face; it took the theme's
  Latin face.
- Documents: text marked right-to-left or complex-script is measured and
  drawn at its complex-script size, as Word sets it, and with its
  complex-script bold and italic, Latin letters in it too. It took the size,
  bold and italic set for other text. Hebrew and Arabic that are not so
  marked keep that other size.
- Documents: a right-to-left paragraph aligned left sits against its right
  margin and one aligned right against its left, as the format defines left
  and right in such a paragraph; they sat on the side they named. A justified
  right-to-left paragraph ends with its last line at the right margin, where
  it ended at the left. Copied text keeps the side such a paragraph sits on.
- Documents: a word whose letters are in more than one run of formatting stays
  on one line, and so does a bracket, a quotation mark or a full stop with the
  word it belongs to; a line could end between any two runs. A word too wide
  for its line is still broken there.
- Documents: a table that names no side cell margins, in itself or in its
  styles, has the 0.08 inch the format gives it; it had 0.075. Tables from
  Word name theirs and stay as they were.
- Documents: distributed text fills every line, the last one too, with even
  gaps between its words, Latin and Arabic alike, each East Asian character a
  word of its own, and centres a line of one word, as Word does; it was
  aligned left. Thai distributed text fills its lines between their
  characters, all but a paragraph's last. Text set to Arabic justification
  (the kashida settings) is justified; it was aligned left.
- Documents: a line beside a floating picture, shape or text box is centred
  or right-aligned in the room beside it, as its paragraph asks. Every such
  line started at the left of that room.
- Documents: Arabic punctuation, digits and signs, and Hebrew punctuation,
  are set in a bundled face that has them where their run's face does not, as
  the letters are. With no letter beside them, as the comma of "، ثم", their
  width was a guess, which left a gap before that comma.
- Documents: a justified or distributed line ends with its last letter at
  the edge, as it starts with its first. The space the line wraps at stayed
  inside the edge and was widened with the others, so each line, in any
  script, ended short of the edge by another distance. It now hangs past the
  edge. Lines break where they did.
- Documents: a right-aligned or centred line that wraps is aligned by its
  letters too, in either direction. It counted the space it wraps at, so its
  text ended a space short of the edge, or sat half a space off the middle.
  Spaces typed at a paragraph's end or before a break still count.
- Documents: a justified line that a page or column break ends is not
  stretched beside a floating picture, shape or text box, nor in columns
  that are balanced or of unequal width; it was there, and nowhere else.
- Documents: a justified line of the body that shows a page number or a page
  count fills its width with the number it shows. Its first word moved off
  the left margin when that number has more than one digit.
- Documents: justified and distributed text in a table cell fills the cell's
  width, as it fills the page's: every line but a paragraph's last, or for
  distributed text every line. It was set flush left. Lines break where they
  did, and rows are as tall. Centred and right-aligned text in a cell whose
  left and right margins differ is aligned between them; it was aligned as
  though the right margin were as wide as the left.
- Documents: a right-to-left paragraph's start indent is at the right and
  its end indent at the left, as Word lays them out, and its first line is
  indented or hangs at the right. They stood where a left-to-right paragraph
  has them. A right-to-left list item has its number at the right, and a
  right-to-left line beside a floating picture fills the room on the
  picture's right first. In either direction, a word too wide for the room
  on one side of a floating picture, shape or text box goes on to the room
  on its other side when that holds it, and otherwise to the next line when
  its own has text already; it was drawn over the picture or the margin.
- Documents: the number of a right-to-left list item reads from the right, as
  typed text does there: the period of "1." is on the left of its digit. It
  was on the right.
- Documents: legacy (VML) text boxes are filled white when they name no fill
  colour, the format's default; they were see-through. Their fill and line
  colours show when written with a palette index, as in `#c0504d [3205]`, and
  their line weight and fill opacity are read; the line was always 1 px. A
  box filled `none` is not filled. Automatic text in a box filled with a dark
  named colour turns white. A hidden legacy watermark is not drawn.
- Documents: legacy (VML) text boxes that the document places on the page
  stand where it places them, and text wraps around them as they say, as
  Word does. They were set in the line of their paragraph, which pushed the
  text after them down, a page in some documents. A box that names no wrap,
  or no wrap type, floats over the text, as Word has it; one with a negative
  stacking order sits behind the text.
- Documents: a legacy (VML) text box set to resize to fit its text takes
  its text's height, as Word sizes it when it lays the page out, and text
  wraps around the box at that height. Its text was cut at the height the
  box was saved at. A box whose text is shorter than its saved height
  shrinks to it, as in Word.
- Documents: a Word text box set to resize to fit its text takes its
  text's height, as its legacy (VML) form does. It kept the size it was
  saved at, which cut its text where the engine lays the text out taller
  than Word did, and left room below it where shorter.
- Documents: a floating legacy (VML) shape sized as a share of its page or
  of the page's margins takes that share of the page it is laid out on, as
  Word sizes it, not the size it was saved at. A text box set to resize to
  fit its text still takes its text's height.
- Documents: a drawing the viewer cannot draw, such as a locked canvas, a
  picture that links to its image rather than embedding it, or a graphic of
  a kind it does not read, takes its room in the line or where it floats,
  and shows the placeholder of a picture that cannot be drawn, as a
  SmartArt diagram does. It took no room, so the text closed over it, and a
  text box set to fit its text shrank to the text around it. A SmartArt
  diagram that carries a picture of itself shows that picture, once,
  instead of a placeholder beside it.
- Documents: legacy (VML) pictures, the previews of embedded objects, such
  as a spreadsheet range or an equation, and signature lines are drawn, in
  the line or where the document places them, in the body, headers and
  footers. They drew nothing and took no room. An object is shown at its
  preview's size, as Word shows it, not at the size it was first inserted
  at. Warped WordArt set in the line takes its room there, though it is not
  drawn yet. A legacy picture turns as its document
  turns it, and one washed out by its document, as Word's picture watermarks
  are, draws as light as the washout asks; a picture watermark drew darker.
- Documents: a chart in a legacy (VML) text box is drawn, as one in a Word
  text box is. It drew nothing.
- Documents: picture bullets draw their picture, as tall as the bullet's
  text, in place of the bullet character they drew, in the body and in
  headers and footers. A bullet whose picture cannot be drawn shows the
  placeholder there; one that holds no picture keeps its character. Like the
  character, the picture is not selectable as a picture of the document.
- Documents: watermarks stand where their document places them, as any
  other picture or shape in a header does. Word's gallery centres them on
  the margins, not the page, so on a page whose margins differ they stood
  off by half the difference. A picture set in a header's line is drawn in
  that line, not as a watermark in the middle of the page, and every
  watermark a header holds is drawn, not only its first. Plain WordArt
  draws its text stretched across its shape, as a text watermark does,
  wherever it stands; it drew nothing. A legacy shape whose style does not
  say what it is placed from is placed from what its wrapping names, the
  page or the margins, as the format has it; a page-sized background
  picture in a header stood off the page's corner by the margins.
  Everything a header or footer holds, its pictures and shapes in front of
  its own text included, is drawn under the page's text and the body's own
  pictures, so a background picture in a header no longer hides the text.
- Documents: horizontal rules lie across the text width of their line, in
  the body and in table cells, in their colour and as tall as the document
  says, centred or aligned as it asks. They drew nothing. A rule is drawn
  flat, without the shading Word can give it.
- Documents: legacy (VML) rectangles, rounded rectangles, ovals, lines and
  straight connectors are drawn, with their fill, line, arrowheads and
  shadow, turned and mirrored as their document says, in the line or where
  the document places them, in the body, headers and footers. Floating ones
  were left out, and those in the line took their room and drew nothing.
  Legacy text boxes turn and mirror too, and take the outline of their
  shape: an oval text box is an oval. A legacy shape whose outline is a
  freeform path still takes its room and draws nothing.
- Documents and presentations: arrowheads are the size Word draws them: 2,
  3 or 5 times as long and as wide as their line is thick, small, medium or
  large, a line under 2 pt drawing the heads of a 2 pt line. Heads on thick
  lines were half as large again, and those on thin lines too small.
- Documents: legacy form fields show. A check box draws as a box, crossed
  when it is checked, at the size it names or the size of its text; a
  drop-down shows its chosen entry, else its default, else its first, as
  Word shows them. Both showed nothing. Text inputs show their text as
  before. The shading Word gives form fields on screen is not drawn.
- Documents: a page border set to show on the first page only, or on every
  page but the first, counts the pages of its own section. A later section's
  first page went without a first-page-only border, and drew one meant for
  every page but the first.
- Documents: EMF pictures in headers and footers are drawn, as in the body.
  They showed a placeholder.
- Documents: a bitmap inside an EMF picture, such as a photo, a logo, a shadow or the
  icon of an embedded file, is drawn with its own colours and shows what lies below where it
  is transparent. It was left out if the picture held it in one of the more common ways, if
  it had few colours or if it was transparent. If the picture shows only a part of it, that
  part is drawn, where all of it was squeezed into the place.
- Documents: a centred text in an EMF picture, such as the name under the icon of an embedded
  file, is centred, and one aligned to the right ends where it should. Each began at the
  place that it is aligned to, and its end was often cut off.
- Documents: the text of an EMF picture, such as the preview of an embedded workbook, is set
  in the font that stands for the one that the picture names, as the text around it is, if
  the reader's computer does not have that font. A wider one stood in, and its letters ran
  into each other. The fonts that only a picture names are loaded too, but for those of
  Chinese, Japanese and Korean, for which the browser has its own.
- Documents and spreadsheets: an EMF picture with room around what is drawn in it, such as
  the icon of an embedded file, keeps that room and its proportions. What is drawn was
  stretched over the whole place, up to eight times as wide as it is.
- Documents and spreadsheets: EMF pictures are drawn as their file says in more cases. A
  line begins where the last one ended; many began in the upper left corner, which showed
  as a fan of lines over a diagram. Greek letters and signs in the Symbol font and its kind
  show as such, and turned text is turned. Text stands at its height, where it was a little
  too high, and in a picture that is made narrower its letters are narrower too. A shape
  with holes has them, arcs, pies and round corners are drawn, lines around shapes are
  dashed, and nothing is drawn outside the area that the file sets for it. A text that is to
  end at a rectangle, such as that of a text box, does.
- Documents and spreadsheets: WMF pictures are drawn, such as older clip art and logos,
  equations of older versions of Word, and the pictures of embedded files and of ActiveX
  controls. A placeholder stood in their place. They are drawn in the text, in headers and
  footers, on sheets and as picture bullets, and are as sharp as the zoom asks for. The signs
  and brackets of equations show too, though the fonts that the equation editor had for them
  are not at hand. A few things that such pictures seldom have are left out, such as patterns
  in a fill.
- Documents: text after a right tab stop at the right margin stays on its
  line, flush with the margin. Depending on the exact text widths, a rounding
  error could wrap it to a line of its own, as with the right-hand part of a
  three-part header or a page number in a footer.
- Documents: page numbers, page counts and note marks inside a text box in
  the body, set in the text or floating, show their page's values, as they
  already did in headers and footers.
- Documents: body text wraps around a picture, chart or text box placed in a
  header or footer when that object is set to wrap text, as Word does, on
  every page that uses that header or footer. The text ran underneath it. A
  header object that wraps text and is positioned above its paragraph now
  sits where it is placed, as in Word, rather than at the top of the header.
- Documents: in Hebrew and Arabic text, punctuation at the end of a word
  sits on its left, as a right-to-left paragraph puts it, and the space
  between two words stays between them. A sentence's closing period was
  drawn right of its last word, and the space after a word went to the edge
  of the line, so the words ran together.
- Documents: a running head (a STYLEREF field in a header or footer) takes
  the height of the heading it shows on each page, as Word does. A heading
  longer than the text saved with the document pushes that page's body down,
  or up from a footer, and that page holds less; a shorter one gives the room
  back. The header or footer kept the height of the saved text, so a longer
  running head overlapped the body. When a page's own heading would only fit
  under a short running head, it moves to the next page, and the page keeps
  the taller header's room, as Word does.
- Documents: a table saved without column widths, or with fewer columns than
  its rows use, draws every cell. Only the first column was drawn: each cell
  after it had no width. Such a table now gets a column per cell, as wide as
  the cell asks or else as its text needs, and its preferred width is
  honoured; it was drawn across the whole text width.
- Documents: a text box drawn in a shape keeps that shape: rounded corners,
  an oval, a triangle, an arrow or a freehand outline, with its gradient or
  pattern fill and its dashed outline. A rounded box drew square, a box in
  any other shape showed its text with no frame at all, a gradient drew as
  one colour and a pattern not at all.
- Documents: shapes with no text in them are drawn: rectangles, bars,
  arrows, callouts, stars, lines, connectors and freehand shapes, in the
  body, in tables, headers, footers and text boxes. They were left off the
  page. A shape set in a line of text takes its width and height there, as a
  picture does, and one set to wrap text keeps text out of its frame. Lines
  draw their arrowheads. A shape filled with a picture shows the picture
  inside its outline, cropped as saved, where it was drawn as a separate
  picture stretched over the shape's frame.
- Documents: a chart in a text box is drawn once, in the box. It was drawn a
  second time over the whole box, and a box set in a line of text took its
  width there twice.
- Documents: a shape styled by the document's theme takes the theme's line
  width, line colour and dash, gradient fill and shadow. Its outline was
  drawn at the widths of Office 2013's theme, half as wide as it should be
  on most shapes in documents made with Word 2007 or 2010; a theme gradient
  drew as one colour, and a theme shadow not at all.
- Documents: a text box, shape or equation set in a line of text, too wide
  for what is left of that line, starts the next line, as a picture does, or
  breaks at an operator, as an equation can. It was left off the page, with
  everything in it.
- Documents: a table that fits its contents, as Word's tables do unless set
  to fixed widths, sizes its columns as Word does: from the widths its cells
  ask for and what is in them, not from the column widths saved with the
  file, which go out of date when another program edits it. A column grows to
  hold its longest word, and one whose cells ask for no width is as wide as
  its text. Where the columns ask for more than the page has, each gives up
  the same part of what it has beyond its longest word. Percentages are
  shared out first, from left to right. A table inside another table's cell
  can widen that cell. In a document Word opens in Compatibility Mode, the
  setting "Allow tables to extend into margins" is honoured.
- Documents: tables are as wide as Word makes them. In a document Word opens
  in Compatibility Mode, a table is laid out in the text width plus its two
  side cell margins: a table set to 100% is that wide, and columns that add
  up to no more than that keep their widths. Such tables were narrowed to the
  text width, which could rewrap their text and add a page. A table with a
  fixed layout takes each cell's own width over the column widths saved with
  it, and is scaled to its table width when it has one; without one it is
  never narrowed, and runs past the margin where it is wider than the text,
  as in Word. An indented table with no width of its own fits the text width
  less its indent. A table inside another table's cell fits between that
  cell's margins, and one inside a table with a fixed layout is fixed too.
- Presentations: shape outlines, connectors and table borders read their line
  as Word shapes do. A line thinner than a pixel is drawn at its width rather
  than a pixel wide; a shape style's line with no width of its own is drawn at
  the theme line's width (1 pt for most shapes) rather than a pixel; a
  gradient line takes its first colour; and the outline of a shape with no
  geometry is centred on its edge.
- Presentations: a line or connector drawn as an ordinary shape draws its
  arrowheads, as connectors already did, and an elbow or curved connector
  shape draws its elbow or curve, where it drew a straight line or, for some,
  a rectangle. An arrowhead on a curved connector points along the curve
  where it ends.
- Documents: a page or column break after a line that its text fills to the
  end starts a new page or column. The break was lost, and the text after it
  ran on.
- Documents: the space between two words is kept where text is laid out again
  at another width, in columns of unequal width or around a picture. A space
  that had fallen at the end of a line was lost, and the two words joined.
- Documents: Hebrew and Arabic text in columns of unequal width, or beside a
  picture on the next page, goes on in the next column or page with
  the words that follow. Words came out of order there.
- Documents: balanced columns share their lines out evenly when the lines do
  not divide by the number of columns. The last column took all that was over,
  so an index of seven entries in four columns was four lines tall, not two.
- Documents: columns that are balanced, because the next section starts below
  them on the same page, keep everything the page holds. The rest of a
  paragraph or a table that ran over from the page before was missing, and so
  was a paragraph that starts its page. Pictures and text boxes set over or
  behind the text were missing too, and the page's footnotes and endnotes,
  those of the text above the columns included. The space above the columns'
  first paragraph is kept as well.
- Documents: the text after a section in columns starts below the tallest
  column. It started below the last one, and was drawn over the others when a
  column break left that one short. Under a title on the same page, the text
  after balanced columns was drawn over them too.
- Documents: page breaks and column breaks work in columns of unequal width,
  and empty paragraphs take up their line there. Both were ignored.
- Documents: where a page break cuts a row of a table inside another table's
  cell, the text before the break is drawn in all its columns. Only the first
  column's was; the others lost theirs.
- Documents: a table inside another table's cell places its text as any other
  table does: centred, right-aligned or indented as the table is, and at the
  height its cells' vertical alignment and the space around its paragraphs
  give it. The text sat at the left and at the top of its cell, with no space
  between paragraphs. A table nested deeper than that shows its text, which
  was left out.
- Documents: a table inside another table's cell draws its cell shading,
  borders and diagonal lines, at any depth and on both sides of a page break,
  and text of automatic colour in it turns white over dark shading. Only its
  text was drawn.
- Documents: a table row starts on a page only when its first line fits there
  with the space above it. The line could be drawn in the bottom margin, or
  below the page.
- Documents: rows at the end of a page break where Word breaks them. A row
  whose minimum height does not fit there opens the next page, and so does a
  row of exact height; the second part of a row that is cut has the minimum
  height again. A cell's last line goes to the next page where the space
  after it does not fit. Each cell is cut where its own lines end, and goes
  on at the top of the next page. Rows of a table inside a cell follow the
  same rules, and one that may not break moves to the next page whole.
- Documents: a cell merged over several rows is one cell. Its text stood in
  the first row and made that row as tall as all of it, its shading stopped
  there, and the table's frame had a gap beside the rows below. The text now
  runs down beside those rows, centred or at the bottom of all of them where
  the cell says so, and only the last row grows, by what the text still
  lacks. Where a page ends between the rows or in the last one, the text goes
  on with them on the next page. A cell marked to continue a merge shows its
  text where there is none above it to continue; it was left empty. Row
  heights and page breaks around merged cells follow Word's.
- Documents: a table is as tall with its borders as in Word. Each horizontal
  border adds its width to the row below it, and the last one closes the table,
  so what follows starts lower and pages break earlier. Where a page cuts a
  table, each part has a border above and below it. This holds in cells,
  headers, footers and text boxes as well, and a border is no longer drawn over
  the text beside it.
- Documents: the space before and after a paragraph is what Word gives it.
  Automatic spacing is 14 pt between two paragraphs, whatever the size of
  their text, and nothing above the first paragraph of a table cell or below
  the last one. It was as tall as the text, in cells too, so tables came out
  too tall and other text too tight. Between two items of one list, on the
  same level or not, it is nothing, so a list is no taller than its lines;
  below the last item of a cell it stays. Space before a paragraph that opens
  a page is dropped after a page break, and after "Page break before" where
  the document is not in Compatibility Mode; it moved the page's text down.
  In a row of exact height it counts, as in any other row. Documents with the
  setting "Don't use HTML paragraph auto spacing" take the numbers saved for
  automatic spacing, and add the space after a paragraph to the space before
  the next. Balanced columns space their paragraphs as the rest of the page
  does; they always added the two. The space before a paragraph that opens one
  of them is in that column, above the paragraph; it was left at the foot of
  the column before, so the text below the columns could start too low. A
  continuous section break leaves the space
  at it as it is; the space after the paragraph above it was lost, so a
  section stood too close below the one before. A heading with space after it
  stays with the table it is kept with, and any heading with a paragraph that
  has a border above it; either could stand alone at the foot of a page.
- Documents: the shading and borders of a paragraph stand where its lines do.
  With line spacing over single they were drawn too high, by more the wider
  the spacing: at double spacing the shading hid the line above, and the
  paragraph's own space below stayed white. They also reach out to a first line
  that hangs, so the number or bullet of a shaded list item is inside, as in
  Word.
- Documents: where two cells name different thin borders for the edge between
  them, the wider one shows. Borders under 0.75 pt all counted as equal.
- Documents: a page or column break inside a table cell does nothing, as in
  Word. The text after it started a new line.
- Documents: a cell that ends with a table is as tall as that table, as in
  Word. The empty paragraph the format requires after the inner table took a
  line.
- Documents: a click or a drag in a table, or in text in columns, selects the
  text under the pointer, or the nearest in the same cell or column. It
  selected text of the first cell or column level with it. In a merged cell
  it selects that cell's text at any height.
- Documents: a selection, search match, comment or link on the line of a
  picture, chart or equation is marked where the line is, and a click on the
  text below a tall picture selects that text. The mark was too low by up to
  a seventh of the line's height, and the click selected the picture's
  paragraph.
- Documents: grouped shapes are drawn. Every shape, text box, picture, chart
  and group inside a group stands at its place in it, at the group's scale,
  and turns and flips with it, its text never mirrored. Search finds text in
  a grouped text box, and its links can be clicked. Most groups showed
  nothing, or a simplified older copy the document carries; in the others one
  text box or picture was stretched over the whole group.
- Documents: drawing canvases are drawn. Every shape, text box, picture,
  chart and group on a canvas stands where it was put, over the canvas's
  background and inside its border, and the canvas takes its room on the page,
  in a line or with text wrapped around it, as in Word. Most canvases showed
  nothing and took no space, so the text after one moved up over its place.
- Documents: a picture, shape or group takes the room Word gives it, so the
  lines and pages around it break where they do in Word. The room its shadow,
  glow or other effects ask for counts, in the line it is set in and for the
  text that wraps around it; text ran up to the object itself. An object
  turned on its side takes a box on its side, and one turned less takes the
  box it has unturned, in both cases with the room the file adds for the
  turn. In a document in Word 2007's compatibility mode that is the unturned
  box at any angle. A link on a picture or shape can be clicked on the object
  itself, and not beside it.
- Documents: a page or column whose lines are more than one line apart holds
  as many of them as in Word. The last line needs room for its text and for a
  border under it; the space that the line spacing adds below it may run into
  the bottom margin. That space had to fit too, so a page could end a line
  early, and the text after it moved on.
- Documents: on a page with no header, or no footer, the text starts and ends
  at the page's margins, also where a margin is smaller than the distance set
  for the header or footer. The text was pushed in to that distance, and a
  full page ran on to the next.
- Documents: a line with a picture, shape or chart is taller by the line
  spacing of one line of text, and by what hangs below the words beside it, as
  in Word. A line whose picture is lower than its text was too low for the
  text, so lines ran into each other, and one with nothing but a low picture
  or a thin rule was as low as that. It is as tall as a line of text now.
- Documents: a text box that floats in a table cell of another text box
  shows its page's number, search finds its text, and its links can be
  clicked. The number was the one saved with the document.
- Documents: a floating picture, shape or group that text wraps around, and
  that has no room left above the bottom margin, goes to the next column or
  page with the line it belongs to and the rest of that paragraph, and takes
  along a heading kept with the paragraph, as in Word. A picture moved without
  its text, and was left out where no text followed it on the next page; a
  shape or group ran off the page. In a document in one of Word's older
  compatibility modes it moves up to the edge of the paper instead, and the
  text beside and above it wraps around it, as it does there. In Word's
  current mode, where that line already starts its page, the object moves up
  to end at the bottom margin, and the text after that line wraps around it
  there, as in Word; a legacy text box does the same. It stayed below the
  margin and kept no text out.
- Documents: a floating picture that text does not wrap around stays on the
  page of its paragraph, as in Word. One that lies below the edge of the paper
  was drawn on a later page, and blank pages were added to reach it.
- Documents: text after a continuous section break wraps around a floating
  picture, shape or group that reaches down from the section before. It ran
  underneath.
- A document or presentation that holds a workbook or another Office file,
  such as the numbers behind a chart, opens as what it is. Where the file
  inside was saved uncompressed, the whole was taken for a spreadsheet or a
  presentation, and did not open. `sniffKind` had the same fault.
- A file whose main part has an unusual name, such as `word/trial.xml`, opens as
  what the folder of its parts says it is. `sniffKind` did not know it, so the
  React and Vue viewers refused it, and a workbook or a presentation like that
  opened as an empty page in the others.
- Files whose parts are named with backslashes or in other capitals than usual open,
  and so do those whose lists of relationships and content types have a namespace prefix.
  Some programs write them. They were refused, by `sniffKind` too.
- Documents whose parts have other names than usual, such as `word/numbering2.xml`, have
  their list numbers, their settings and the colours and fonts of their theme. Only the
  usual names were looked for.
- A file with elements nested more than 256 deep opens without those. All of it was
  refused.
- A part is found wherever its relationship leads, with `..` or a backslash in the path too.
  A picture of a header or a chart that is kept in another folder was missing from a
  document. Of two parts that can be the main one, the first that the file names opens. It
  could be either.
- Files whose parts are in UTF-16, ISO-8859-1 or windows-1252 show their text, as some
  programs write them. A cell with an accented letter in it was empty, and a part in UTF-16
  was empty as a whole.
- A value that a file should have and does not, such as the size of a font, costs only
  what cannot be without it. One of them could keep a whole document or workbook from
  opening, all rules of a sheet from showing, or a table from a slide. A table on a slide
  whose columns do not say how wide they are has the width of its frame.
- Documents and spreadsheets: a character that the file writes by its number, such as
  `&#8364;` for a euro sign, shows in every text. It was missing from the text of a
  document and from that of a cell. A text watermark showed the number itself, and a
  conditional format whose cells are written that way did not show. A number that stands
  for no character, such as `&#0;`, shows nothing. In a number format and in a watermark it
  showed as it is written.
- Text that a file has in a CDATA section, as some programs write it, shows in every place.
  It was missing where the element around it has an attribute, as most texts of a document
  have, and from the comments, the chart titles and the conditional formats of a workbook,
  and an object placed with such numbers lay in the wrong place or was left out.
- A font whose name has an `&` in it is loaded and used in themes, in charts and in cells with
  more than one font.
- Documents: one whose part with the styles or the properties is missing or damaged opens
  without them. It was refused.
- Documents: a font used only in a text box, a shape or a group, in a
  footnote or endnote, for the numbers of a list or by a table style is
  loaded, and so is the math font for an equation in a text box or a note.
  Their text was drawn in a fallback font, unless the body used the same one.
  The font for the bullets of symbol fonts is loaded only where a list level
  in use needs it.
- Documents: the complex-script and East Asian fonts a table style gives its
  cells are loaded, and so are the complex-script font of text that only the
  style marks right-to-left or complex-script, and the substitute for a
  symbol font only the style names. Such text was drawn in a fallback font.
  Of a table style's own fonts, only those its table's cells use are loaded.
- Documents: a text watermark draws in its font, bold and italic too, or in the
  substitute that other text in that font gets. Where the font was not
  installed, it drew in the browser's default one. It is also as wide as its
  shape. Unless the viewer was set to run without a worker, a long one ran off
  the page.
- Documents: a search match in a floating text box, shape or group with a fill
  is marked, and so is one on shading in a footer. The mark was painted under
  the fill.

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
