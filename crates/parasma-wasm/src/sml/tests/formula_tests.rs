//! What formulas (§18.17) come to in a cell: which are read, in which order they are worked
//! out, and what each function makes of what it is given.

use std::cell::Cell;
use std::collections::HashMap;

use crate::sml::formula::{Cells, Formula, Totals};
use crate::sml::merges::MergeRegion;
use crate::sml::model::CellValue::{self, Bool, Empty, Error, Number, Text, Unknown};
use crate::sml::names::Names;
use crate::test_clock::processor_seconds;

/// Two sheets. The first is called `One`, the other `It's 2`.
struct Book {
    cells: HashMap<(usize, u32, u32), CellValue>,
    now: Option<f64>,
    date1904: bool,
    steps: Cell<usize>,
    letters: Cell<usize>,
}

impl Book {
    /// Column A of the first sheet from row 1 on, and D7 of the other.
    fn new() -> Self {
        let text = |text: &str| Text(text.into());
        let column = [Number(5.0), text("Apple pie"), Bool(true), Error("#N/A".into()), Empty, Unknown, text("12"), text("3/4/2020"), text("")];
        let mut cells: HashMap<_, _> = (1..).zip(column).map(|(row, value)| ((0, row, 1), value)).collect();
        cells.insert((1, 7, 4), Number(77.0));
        // 14 December 2026, a Monday, at noon.
        Book { cells, now: Some(46_370.5), date1904: false, steps: Cell::new(1 << 22), letters: Cell::new(1 << 25) }
    }

    /// What a formula of the cell B2 says of a cell of the first sheet: `Err` if it is not read.
    fn ask_at(&self, formula: &str, at: (u32, u32)) -> Result<Option<bool>, ()> {
        let formula = Formula::read(formula, 0, (2, 2), &Names::of_sheets(vec![("One".into(), 0), ("It's 2".into(), 1)])).ok_or(())?;
        let (holds, last) = formula.holds(at, self);
        assert!((at.1..=16_384).contains(&last));
        Ok(holds)
    }

    #[track_caller]
    fn check(&self, expected: Result<Option<bool>, ()>, formulas: &[&str]) {
        for formula in formulas {
            assert_eq!(self.ask_at(formula, (2, 2)), expected, "{formula}");
        }
    }
}

impl Cells for Book {
    fn value(&self, sheet: usize, (row, col): (u32, u32)) -> (CellValue, u32) {
        (self.cells.get(&(sheet, row, col)).cloned().unwrap_or(Empty), col)
    }

    fn now(&self) -> Option<f64> {
        self.now
    }

    fn date1904(&self) -> bool {
        self.date1904
    }

    fn spend(&self, steps: usize, letters: usize) -> bool {
        let left = self.steps.get().checked_sub(steps).zip(self.letters.get().checked_sub(letters));
        left.map(|(steps, letters)| (self.steps.set(steps), self.letters.set(letters))).is_some()
    }

    fn totals(&self, sheet: usize, range: MergeRegion) -> Result<Totals, CellValue> {
        Totals::of(self, sheet, range)
    }
}

const TRUE: Result<Option<bool>, ()> = Ok(Some(true));
const FALSE: Result<Option<bool>, ()> = Ok(Some(false));
const NOT_KNOWN: Result<Option<bool>, ()> = Ok(None);

#[test]
fn a_formula_is_worked_out_in_the_order_of_excel() {
    let book = Book::new();
    book.check(TRUE, &[
        "-2^2=4", "2^3^2=64", "2^-1=0.5", "1+2*3=7", "(1+2)*3=9", "8/4/2=1", "8-4-2=2", "-3%=-0.03", "--3=3", "+3=3", "50%%=0.005",
        "1&2=\"12\"", "1+1&2=\"22\"", "\"a\"&\"b\"=\"ab\"", "1<2=TRUE", "2>=2", "2<=2", "1<>2", " ( 1 + 1 ) = 2 ", "1.5E+1=15", "1e3=1000", ".5=1/2", "2.=2",
        "\n1 =\t1\r\n", "\"say \"\"hi\"\"\"=\"SAY \"\"HI\"\"\"",
    ]);
    book.check(FALSE, &["1=2", "(1<2)=2", "0", "-0", "\"\"", "\"x\"", "FALSE", "1/0", "#N/A", "-\"x\""]);
}

/// A cell is named from where the formula stands, B2, unless a `$` holds it.
#[test]
fn a_reference_moves_with_the_cell() {
    let book = Book::new();
    let ask = |formula, at| book.ask_at(formula, at);
    assert_eq!([ask("A1=5", (2, 2)), ask("A1=5", (3, 2)), ask("$A$1=5", (3, 9)), ask("A$1=5", (3, 2)), ask("A$1=5", (3, 3))], [TRUE, FALSE, TRUE, TRUE, FALSE]);
    assert_eq!([ask("$A1=5", (2, 9)), ask("$A1=5", (3, 9)), ask("a1=5", (2, 2)), ask("One!A1=5", (2, 2)), ask("oNE!$A$1=5", (9, 9))], [TRUE, FALSE, TRUE, TRUE, TRUE]);
    assert_eq!([ask("'It''s 2'!$D$7=77", (2, 2)), ask("'it''s 2'!C6=77", (3, 3)), ask("'It''s 2'!C6=77", (2, 2))], [TRUE, TRUE, FALSE]);
    // Over the edge of the sheet is its other side.
    assert_eq!([ask("A1=5", (1_048_576, 2)), ask("A1048576=5", (3, 2)), ask("XFD1=5", (2, 3)), ask("A2=\"Apple Pie\"", (2, 1))], [FALSE, TRUE, TRUE, FALSE]);
    assert_eq!([ask("ROW()*100+COLUMN()=1409", (14, 9)), ask("ROW(A1)*100+COLUMN(A1)=1308", (14, 9)), ask("ROW($A$1)=1", (14, 9))], [TRUE; 3]);
}

/// What more than single cells and the known functions would be needed for. Only what is made
/// of it is not known.
#[test]
fn what_is_not_known_makes_the_answer_so() {
    let book = Book::new();
    book.check(NOT_KNOWN, &[
        "COUNT(1)", "COUNT(A1:A3)>1", "SUM(A5:A6)", "SUM(A:A)", "MAX(A1:A2049)", "SUM(A7:XFD999)", "MIN(A1:INDEX(A1,1))", "MIN(One!A1:One!A2)", "AND(A1:A3)", "A1:A3", "A1:A3=1", "Total", "Total>1", "One!Total", "Three!A1", "'[1]One'!A1", "One:Two!A1=1", "A:A", "$1:$1", "1:1", "A1048577",
        "XFE1", "A0", "INDIRECT(\"A1\")=5", "_xlfn.XLOOKUP(1,A1,A2)", "A6", "A6=1", "ISERROR(A6)", "ISBLANK(A6)", "NOT(A6)", "IF(A6,1,1)", "AND(FALSE,A6)", "OR(TRUE,A6)",
        "A6&\"\"=\"\"", "ROW(A1:A2)=1", "COUNT(1)*0=0", "A8+1>0", "\"1,000\"+1=1001", "IF(TRUE,A6,1)",
    ]);
    book.check(TRUE, &["IF(TRUE,1,COUNT(A1:A3))", "IF(FALSE,A6,1)", "ROW(A6)=6", "ISNUMBER(IF(A1=5,1,Total))"]);
    book.check(Err(()), &[
        "", " ", "1+", "*1", "(1", "1)", "()", "1 2", "A1 A2", "A1,A2", "(A1,A2)", "IF(1)", "IF(1,2,3,4)", "NOT()", "TRUE(1)", "MOD(1)", "\"a", "'One'A1", "'One", "One!", "One!!A1",
        "{1,2}", "[1]One!A1", "#WHAT!", "=1", "1==1", "1<>", "<1", "@A1", "A1#", "AND(1", "AND(1,", "%", "1%2", "LEN(\"a\";1)",
    ]);
}

#[test]
fn an_error_comes_through_and_the_first_of_two_does() {
    let book = Book::new();
    book.check(TRUE, &[
        "ISNA(A4)", "ISNA(A4+1/0)", "ISERR(1/0+A4)", "ISNA(A4&\"\")", "ISNA(-A4)", "ISNA(NOT(A4))", "ISNA(AND(A4,1/0))", "ISERR(OR(1,1/0))", "ISNA(IF(A4,1,2))", "ISNA(LEN(A4))",
        "ISERROR(#REF!)", "ISERROR(One!#REF!)", "ISERROR(#REF!$A$1)", "ISERR(#DIV/0!)", "ISERR(#VALUE!)", "ISERR(#NAME?)", "ISERR(#NUM!)", "ISERR(#NULL!)", "ISNA(#N/A)", "NOT(ISERR(#N/A))",
        "ISERR(1E+300*1E+300)", "ISERR((-1)^0.5)", "ISERR(\"x\"+1)", "ISERR(MOD(1,0))", "ISERR(ROW(1))",
    ]);
    // Not even that it differs is true of an error.
    book.check(FALSE, &["#REF!<>\"OK\"", "A4=A4", "A4<>1", "AND(1,A4)", "IF(A4,1,1)"]);
}

#[test]
fn values_are_taken_for_what_is_asked_for() {
    let book = Book::new();
    book.check(TRUE, &[
        "\"3\"+1=4", "\" 3 \"*2=6", "TRUE+1=2", "A5+1=1", "A5=0", "A5=\"\"", "A5=FALSE", "A5=A10", "0=A5", "\"\"=A5", "A7+1=13", "NOT(A5)", "NOT(\"false\")", "IF(\"true\",1,0)", "\"TRUE\"",
        "A1&A3=\"5TRUE\"", "A5&\"x\"=\"x\"", "LEN(1/4)=4", "1<\"a\"", "\"z\"<FALSE", "\"b\">\"A\"", "\"a\"=\"A\"", "\"1\"<>1", "1<>TRUE", "0.1+0.2=0.3", "1.1-1=0.1",
    ]);
    // Texts and nothing in a cell do not count for these two.
    book.check(TRUE, &["AND(A2,A5,1)", "OR(A2,A5,A3)", "ISERR(AND(A2,A5))", "ISERR(OR(A5))", "ISERR(AND(\"x\",1))", "AND(\"TRUE\",2)", "NOT(AND(1,))"]);
    book.check(TRUE, &["IF(1,,5)=0", "IF(0,5)=FALSE", "IF(0,5,)=0", "IF(1,A5)=\"\"", "IF(2,3,4)=3"]);
}

/// Of what is in cells only the numbers count, and of what stands in the formula all does that
/// can be one.
#[test]
fn a_range_comes_to_one_number() {
    let book = Book::new();
    book.check(TRUE, &[
        "SUM(A1:A3)=5", "SUM(A3:A1)=5", "SUM($A$1:B2)=5", "SUM(A1:A3,2,A1)=12", "SUM(\"3\",TRUE,2)=6", "SUM(A2,A3,A5,A7)=0", "SUM(A1:A2,'It''s 2'!A1:D9)=82", "SUM('it''s 2'!C6:D7)=77",
        "MIN(A1:A3)=5", "MIN(A1:A3,-1)=-1", "MAX(A1:A3)=5", "MAX(A2:A3)=0", "MIN(A2)=0", "MAX(-3,-2)=-2", "AVERAGE(A1:A3,3)=4", "AVERAGE(A1,A2,A5,3)=4", "SUM(1,)=1", "AVERAGE(3,)=1.5",
        "ISERR(AVERAGE(A2:A3))", "ISERR(SUM(\"x\"))", "ISNA(SUM(A1:A4))", "ISNA(MAX(1,A4))", "ISERR(SUM(1E+308,1E+308))", "-SUM(A1:A2)^2=25",
    ]);
    // From another cell the range is another one too.
    assert_eq!([book.ask_at("SUM(A1:A2)=5", (3, 2)), book.ask_at("SUM(A$1:A2)=5", (3, 2)), book.ask_at("SUM(A1:B1)=5", (2, 3))], [FALSE, TRUE, FALSE]);
}

#[test]
fn what_a_cell_holds_is_told() {
    let book = Book::new();
    book.check(TRUE, &["ISBLANK(A5)", "ISNUMBER(A1)", "ISTEXT(A2)", "ISTEXT(A9)", "ISERROR(A4)", "ISNA(A4)", "TRUE()", "NOT(FALSE())", "true", "isnumber(a1)"]);
    book.check(FALSE, &["ISBLANK(A9)", "ISBLANK(\"\")", "ISNUMBER(A7)", "ISNUMBER(A3)", "ISTEXT(A1)", "ISTEXT(A5)", "ISERROR(A1)", "ISERR(A4)", "ISNA(1/0)"]);
}

#[test]
fn texts_are_cut_and_searched() {
    let book = Book::new();
    book.check(TRUE, &[
        "LEN(A2)=9", "LEN(A5)=0", "LEN(\"\u{1F600}\")=2", "TRIM(\"  a   b \")=\"a b\"", "LEN(TRIM(\"  a   b \"))=3", "LEFT(A2)=\"A\"", "LEFT(A2,5)=\"Apple\"", "LEFT(A2,99)=A2", "LEFT(A2,0)=\"\"",
        "RIGHT(A2,3)=\"pie\"", "RIGHT(A2)=\"e\"", "RIGHT(A2,99)=A2", "MID(A2,7,2)=\"pi\"", "MID(A2,7,99)=\"pie\"", "MID(A2,99,1)=\"\"", "LEFT(\"\u{1F600}x\",2)=\"\u{1F600}\"", "LEFT(123,2)=\"12\"",
        "EXACT(UPPER(\"straße é\"),\"STRAßE É\")", "EXACT(LOWER(\"ÀB\"),\"àb\")", "NOT(EXACT(\"a\",\"A\"))", "EXACT(12,\"12\")",
        "SEARCH(\"PIE\",A2)=7", "SEARCH(\"p\",A2,4)=7", "SEARCH(\"p?e\",A2)=3", "SEARCH(\"p*e\",A2)=2", "SEARCH(\"*e\",A2)=1", "SEARCH(\"~*\",\"a*b\")=2", "SEARCH(\"~~\",\"a~b\")=2", "SEARCH(\"\",A2)=1",
        "SEARCH(\"p*pi\",A2)=2", "SEARCH(\"é\",\"\u{1F600}É\")=3", "FIND(\"p\",A2)=2", "FIND(\"p\",A2,4)=7", "FIND(\"?\",\"a?\")=2", "SEARCH(1,212)=2",
    ]);
    book.check(TRUE, &[
        "ISERR(FIND(\"P\",A2))", "ISERR(SEARCH(\"x\",A2))", "ISERR(SEARCH(\"a\",A2,0))", "ISERR(SEARCH(\"a\",A2,11))", "ISERR(LEFT(A2,-1))", "ISERR(MID(A2,0,1))", "ISERR(MID(A2,1,-1))",
        "ISERR(SEARCH(\"p?ex\",A2))",
    ]);
}

#[test]
fn numbers_are_rounded_and_divided() {
    let book = Book::new();
    book.check(TRUE, &[
        "MOD(7,3)=1", "MOD(-1,3)=2", "MOD(1,-3)=-2", "MOD(ROW(),2)=0", "ABS(-2)=2", "INT(-1.5)=-2", "INT(1.9)=1", "ROUND(2.5,0)=3", "ROUND(-2.5,0)=-3", "ROUND(1.005,2)=1.01", "ROUND(1234,-2)=1200",
        "ROUND(1E+300,300)=1E+300", "ROUND(5,-400)=0", "ROUND(2.4,0.9)=2", "ISEVEN(0)", "ISEVEN(-2)", "ISEVEN(2.9)", "ISODD(-3)", "NOT(ISODD(2))",
    ]);
}

/// The days of both date systems (§18.17.4.1), and the time of the host.
#[test]
fn dates_count_from_the_day_of_their_system() {
    let mut book = Book::new();
    book.check(TRUE, &[
        "TODAY()=46370", "NOW()=46370.5", "WEEKDAY(TODAY())=2", "YEAR(NOW())=2026", "MONTH(NOW())=12", "DAY(NOW())=14", "DATE(2026,12,14)=TODAY()", "DATE(2024,14,1)=45689", "DATE(2024,0,1)=45261",
        "DATE(2024,3,0)=DATE(2024,2,29)", "DATE(126,12,14)=TODAY()", "DATE(1900,1,1)=1", "DATE(1900,2,29)=60", "DATE(1900,3,1)=61", "MONTH(60)=2", "DAY(60)=29", "YEAR(0)=1900",
        "EDATE(DATE(2024,1,31),1)=DATE(2024,2,29)", "EDATE(DATE(2024,3,31),-1)=DATE(2024,2,29)", "EDATE(DATE(2023,11,30),14)=DATE(2025,1,30)", "MONTH(TODAY())=MONTH(EDATE(TODAY(),0))",
        "WEEKDAY(46370,1)=2", "WEEKDAY(46370,2)=1", "WEEKDAY(46370,3)=0", "WEEKDAY(46370,11)=1", "WEEKDAY(46370,17)=2", "WEEKDAY(46370,16)=3", "WEEKDAY(1)=1",
        "ISERR(DATE(10000,1,1))", "ISERR(DATE(-1,1,1))", "ISERR(DATE(1900,1,-1))", "ISERR(YEAR(-1))", "ISERR(DAY(2958466))", "YEAR(2958465)=9999", "ISERR(WEEKDAY(1,4))", "ISERR(EDATE(1,-2))",
    ]);
    book.date1904 = true;
    book.check(TRUE, &["DATE(2026,12,14)=44908", "DATE(1904,1,2)=1", "DATE(4,1,2)=1", "ISERR(DATE(1903,12,31))", "YEAR(0)=1904", "DAY(0)=1", "WEEKDAY(0)=6", "EDATE(0,1)=31"]);
    book.now = None;
    book.check(NOT_KNOWN, &["TODAY()>0", "NOW()"]);
}

/// However deep or long, a formula is worked out to its end or not read, and one that reads
/// a lot of text ends as well.
#[test]
fn a_formula_has_an_end() {
    let book = Book::new();
    let deep = |n: usize| "(".repeat(n) + "1" + &")".repeat(n);
    book.check(TRUE, &[&deep(1000), &("-".repeat(2000) + "1=1"), &("NOT(".repeat(1000) + "1" + &")".repeat(1000)), &format!("{}1=1000", "1+".repeat(999))]);
    book.check(Err(()), &[&deep(5000), &"(".repeat(1000), &")".repeat(1000), &format!("LEN(\"{}\")", "a".repeat(256)), &"9".repeat(400)]);
    book.check(TRUE, &[&format!("LEN(\"{}\")=255", "é".repeat(255)), &format!("AND({}1)", "1,".repeat(254))]);
    book.check(Err(()), &[&format!("AND({}1)", "1,".repeat(255))]);

    // A text cannot grow without an end either.
    let double = |n: usize| (0..n).fold("REPT".to_string(), |text, _| format!("{text}&{text}")).replace("REPT", "$A$2");
    book.check(TRUE, &[&format!("LEN({})=9216", double(10))]);
    let mut book = Book::new();
    book.cells.insert((0, 2, 1), Text("a".repeat(20_000).into()));
    book.check(TRUE, &["ISERR(A2&A2)", "LEN(A2)=20000"]);

    // Every place in it is one where what is sought could begin.
    let searches = "ISERROR(SEARCH(\"a*a*a*a*a*a*b\",A2))&".repeat(100) + "1=\"\"";
    let before = processor_seconds();
    for _ in 0..100 {
        book.ask_at(&searches, (2, 2)).expect("a formula");
    }
    assert_eq!(book.ask_at(&searches, (2, 2)), NOT_KNOWN);
    let took = processor_seconds() - before;
    assert!(took < 20.0, "{took} s");
}

/// Whatever stands in a file, it is read or not, and nothing breaks.
#[test]
fn any_text_can_stand_for_a_formula() {
    let book = Book::new();
    let words = [
        "(", ")", ",", "+", "-", "*", "/", "^", "&", "=", "<", ">", "%", ":", " ", "\"", "'", "!", "#", "#REF!", "#N/A", "$", ".", "1", "9E+9", "1e", "0", "A1", "$A$2", "A6", "XFD1048576",
        "One!", "'It''s 2'!", "é", "\u{1F600}", "\"a*\"", "\"~\"", "TRUE", "AND(", "OR(", "NOT(", "IF(", "ISERROR(", "LEN(", "TRIM(", "LEFT(", "RIGHT(", "MID(", "UPPER(", "SEARCH(", "FIND(", "ROW(",
        "COLUMN(", "MOD(", "INT(", "ROUND(", "ISEVEN(", "TODAY(", "DAY(", "WEEKDAY(", "DATE(", "EDATE(", "SUM(", "{", "[", ";", "\\", "\u{0}",
    ];
    let mut seed = 11_u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let mut read = 0;
    for _ in 0..200_000 {
        let mut formula: String = (0..1 + next(9)).map(|_| words[next(words.len())]).collect();
        // Half of them have their brackets closed, or few would be read.
        if next(2) == 0 {
            let open = formula.matches('(').count().saturating_sub(formula.matches(')').count());
            formula += &")".repeat(open);
        }
        let at = [(1, 1), (2, 2), (1_048_576, 16_384)][next(3)];
        read += usize::from(book.ask_at(&formula, at).is_ok());
        (book.steps.set(1 << 22), book.letters.set(1 << 25));
    }
    assert!(read > 5000, "{read} were read");
}
