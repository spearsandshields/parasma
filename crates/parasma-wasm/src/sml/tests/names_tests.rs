//! What the names in the formula of a rule stand for: what the workbook defines (§18.2.5) and
//! the columns of its tables (§18.5.1.3). Each is seen by the bar that ends at it.

use crate::sml::SmlRenderer;

use super::bar_tests::{all, older, COLS};
use super::look_tests::NS;
use super::rule_formula_tests::workbook_of;
use super::rule_tests::{cells, text};
use super::scale_tests::numbers;
use super::tab_tests::{rel, rels};

/// The rows of the table on the second sheet: its header, 20, 30 and 50, and its total.
fn income() -> String {
    let row = |n, name, amount| cells(n, &[None, text(name), Some(amount)]);
    let rows = [("Pay", "20"), ("Rent", "30"), ("Gifts", "50"), ("Total", "100")];
    let rows: String = (3..).zip(rows).map(|(n, (name, amount))| row(n, name, ("n", amount))).collect();
    format!("<sheetData>{}{rows}</sheetData>", row(2, "Source", ("str", "Amount [EUR]")))
}

const TABLE: &str = r#"<tableColumns count="2"><tableColumn id="1" name="Source"/><tableColumn id="2" name="Amount [EUR]"/></tableColumns></table>"#;

/// A first sheet that has 50 in A1 with a bar from 0 to `end`, and a second one with a table.
fn book(end: &str, names: &str) -> SmlRenderer {
    let bar = older("A1", 1, "", [("num", "0"), ("formula", end)], "");
    let first = format!("{COLS}<sheetData>{}</sheetData>{bar}", cells(1, &numbers(["50"])));
    let table = format!(r#"<table xmlns="{NS}" id="1" name="Other" displayName="Income" ref="B2:C6" totalsRowCount="1">{TABLE}"#);
    let parts = [("xl/worksheets/_rels/sheet2.xml.rels", &*rels(&rel("rId1", "table", "../tables/table1.xml"))), ("xl/tables/table1.xml", &table)];
    workbook_of("", &[first, income()], &format!("<definedNames>{names}</definedNames>"), &parts)
}

/// From where to where the bar goes, and "" if there is none.
#[track_caller]
fn bar(end: &str, names: &str) -> String {
    let bars = all(&book(end, names));
    bars.first().map_or(String::new(), |(_, bar)| bar.split(' ').next().unwrap_or_default().to_string())
}

fn name(name: &str, more: &str, formula: &str) -> String {
    format!(r#"<definedName name="{name}" {more}>{formula}</definedName>"#)
}

/// How far a bar for 50 goes if it is the longest at 100, and if it is so at 200.
const OF_100: &str = "0-50";
const OF_200: &str = "0-30";

#[test]
fn a_bar_ends_at_the_sum_of_a_column_of_a_table() {
    let column = "Income[Amount '[EUR']]";
    let total = |formula: &str| name("Total", "", formula);
    assert_eq!(bar("Total", &total(&format!("SUM({column})"))), OF_100, "without its header and its total row");
    assert_eq!(bar("total*2", &total(&format!("SUM(income[amount '[eur']])"))), OF_200, "in any case");
    assert_eq!(bar(&format!("MAX({column})*AVERAGE(1,3)"), ""), OF_100, "without a name");
    for unknown in ["Income[Amount]", "Costs[Amount '[EUR']]", "Income[[#Totals],[Amount '[EUR']]]", "Income"] {
        assert_eq!(bar("Total", &total(&format!("SUM({unknown})"))), "", "{unknown}");
    }
}

#[test]
fn a_name_stands_for_a_value_a_cell_or_a_range() {
    let hundred = [
        ("End", name("End", "", "100")),
        ("S2!End", name("End", r#"localSheetId="1""#, "100")),
        ("SUM(End)", name("End", "", "'S2'!$C$3:$C$5")),
        ("End", name("End", "", "S2!$C$6")),
        ("2*(End)", name("End", "", "S2!$C$3+S2!$C$4")),
        ("end", name("End", "", "Step*2") + &name("Step", "", "S2!$C$5")),
    ];
    for (end, names) in hundred {
        assert_eq!(bar(end, &names), OF_100, "{end} {names}");
    }
    let both = name("End", "", "200") + &name("End", r#"localSheetId="0""#, "100");
    assert_eq!([bar("End", &both), bar("S2!End", &both)], [OF_100, OF_200], "that of the sheet goes first");
    // A cell that is not fixed stands as for A1, where the bar is.
    assert_eq!(bar("End", &name("End", "", "S2!C6")), OF_100);
}

/// A name that is not known, that leads to itself or that grows without end leaves the bar out,
/// and what is asked for without a name is known all the same.
#[test]
fn a_name_that_leads_nowhere_does_no_harm() {
    let twice = |of: &str| [of; 300].join("+");
    let grows: String = (1..8).map(|n| name(&format!("N_{n}"), "", &twice(&format!("N_{}", n + 1)))).collect::<String>() + &name("N_8", "", "1");
    for (end, names) in [("End", String::new()), ("End", name("End", "", "End+1")), ("End", name("End", "", "1+")), ("N_1", grows)] {
        let r = book(end, &names);
        assert!(all(&r).is_empty(), "{end}");
        let other = older("A1", 2, "", [("num", "0"), ("formula", "SUM(A1,50)")], "");
        let first = format!("{COLS}<sheetData>{}</sheetData>{}{other}", cells(1, &numbers(["50", "50"])), older("B1", 1, "", [("num", "0"), ("formula", end)], ""));
        let r = workbook_of("", &[first], &format!("<definedNames>{names}</definedNames>"), &[]);
        assert_eq!(all(&r).iter().map(|(cell, _)| *cell).collect::<Vec<_>>(), [(1, 1)], "{end}");
    }
}
