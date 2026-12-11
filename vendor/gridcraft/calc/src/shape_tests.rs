//! xljs: formulas of one shape that share a tree (`gridcraft_formula::shape`,
//! `gridcraft_model::Shapes`). This file is xljs's.
//!
//! Each case is a workbook built twice from the same inputs, once with a tree for every formula
//! and once with the formulas of each shape sharing one. Both are calculated, edited and
//! calculated again, and every cell must show the same.

use std::sync::Arc;

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{Cell, DefinedName, Formula, Shapes, Sheet, Table, TableColumn, TotalsFn, Workbook};

use crate::Calc;

fn a1(s: &str) -> CellRef {
    CellRef::parse(s).unwrap()
}

/// One input: sheet, cell, text (a formula starts with `=`; `{=…}` over a range is a legacy
/// array formula entered in it).
type Input = (usize, String, String);

struct Pair {
    plain: Workbook,
    shared: Workbook,
    shapes: Shapes,
    calc: (Calc, Calc),
}

impl Pair {
    fn new(wb: Workbook) -> Pair {
        Pair { plain: wb.clone(), shared: wb, shapes: Shapes::default(), calc: (Calc::new(), Calc::new()) }
    }

    fn put(&mut self, sheet: usize, c: &str, input: &str) {
        let (at, array) = match c.split_once(':') {
            Some((first, _)) => (a1(first), RangeRef::parse(c)),
            None => (a1(c), None),
        };
        for shared in [false, true] {
            let wb = if shared { &mut self.shared } else { &mut self.plain };
            let cell = if let Some(text) = input.strip_prefix('=') {
                let mut f = Formula::new(text);
                f.array = array;
                if shared {
                    self.shapes.share(&mut f, at);
                }
                Cell::formula(f)
            } else {
                Cell::value(gridcraft_core::parse::parse_input(input, wb.date_system).value)
            };
            wb.sheet_mut(sheet).unwrap().cells.set(at, cell);
        }
    }

    fn all(&mut self, inputs: &[Input]) {
        for (s, c, t) in inputs {
            self.put(*s, c, t);
        }
    }

    /// Formulas of the shared workbook that do not hold a tree of their own.
    fn sharing(&self) -> usize {
        self.shared.sheets.iter().flat_map(|s| s.cells.iter()).filter(|(_, c)| c.formula.as_ref().is_some_and(|f| !f.shift.is_none())).count()
    }

    fn compare(&self, what: &str) {
        for (si, (p, s)) in self.plain.sheets.iter().zip(&self.shared.sheets).enumerate() {
            let used = p.used_range().into_iter().chain(s.used_range()).reduce(|a, b| a.union(&b));
            let Some(used) = used else { continue };
            for c in used.iter() {
                assert_eq!(p.value(c), s.value(c), "{what}: sheet {si}, {c}");
            }
        }
    }

    fn calculate(&mut self, what: &str) {
        self.calc.0.rebuild(&self.plain);
        self.calc.0.recalc_all(&mut self.plain);
        self.calc.1.rebuild(&self.shared);
        self.calc.1.recalc_all(&mut self.shared);
        self.compare(what);
    }

    /// Writes a constant and calculates what depends on it.
    fn edit(&mut self, sheet: usize, c: &str, input: &str) {
        self.put(sheet, c, input);
        self.calc.0.cells_changed(&mut self.plain, &[(sheet, a1(c))]);
        self.calc.1.cells_changed(&mut self.shared, &[(sheet, a1(c))]);
        self.compare(&format!("after {c} = {input}"));
    }

    fn value(&self, sheet: usize, c: &str) -> Value {
        self.shared.sheets[sheet].value(a1(c))
    }
}

fn name(name: &str, formula: &str) -> DefinedName {
    DefinedName { name: name.into(), scope: None, formula: formula.into(), comment: String::new(), hidden: false }
}

/// Rows 2 to 31 of the first sheet: numbers in A and B, text in C, and the columns of formulas
/// `make` gives for each row.
fn rows(make: &dyn Fn(u32) -> Vec<(&'static str, String)>) -> Vec<Input> {
    let mut out = Vec::new();
    for r in 2..=31u32 {
        out.push((0, format!("A{r}"), format!("{}", r * 3 % 11)));
        out.push((0, format!("B{r}"), format!("{}", f64::from(r) / 4.0)));
        out.push((0, format!("C{r}"), ["x", "y", "z"][(r % 3) as usize].to_string()));
        for (col, text) in make(r) {
            out.push((0, format!("{col}{r}"), text));
        }
    }
    out
}

#[test]
fn filled_columns_calculate_as_their_own_trees_do() {
    let mut wb = Workbook::new();
    wb.sheets.push(Arc::new(Sheet::new("Other")));
    wb.names = vec![name("Rate", "0.5"), name("Left", "Sheet1!XFD1"), name("Above", "Sheet1!A1048576"), name("Twice", "LAMBDA(v,v*2)")];
    let mut p = Pair::new(wb);
    p.all(&[(0, "A1".into(), "10".into()), (0, "B1".into(), "2".into()), (1, "A1".into(), "100".into())]);
    for r in 1..=31u32 {
        p.put(1, &format!("B{r}"), &format!("{}", r * 7));
        p.put(1, &format!("C{r}"), &format!("=B{r}+Sheet1!A{r}"));
    }
    p.all(&rows(&|r| {
        vec![
            ("D", format!("=A{r}*B{r}")),
            ("E", format!("=IF(A{r}>$A$1/2,D{r}+1,D{r}-B$1)")),
            ("F", format!("=SUM(D$2:D{r})")),
            ("G", format!("=C{r}&\"-\"&TEXT(A{r},\"00\")")),
            ("H", format!("=SUMIF($C$2:$C$31,C{r},$A$2)")),
            ("I", format!("=Other!C{r}+Other!$A$1+SUM(Other!B{r}:B{})", r + 2)),
            ("J", format!("=Rate*A{r}+Left")),
            ("K", format!("=INDIRECT(\"A\"&ROW())+ROW(A{r})+COLUMN(B{r})")),
            ("L", format!("=LET(v,A{r},w,B{r},LAMBDA(k,k*v+B{r})(w))")),
            ("M", format!("=SUM(MAP(A{r}:B{r},LAMBDA(q,q+A{r})))+Twice(A{r})")),
            ("N", format!("=VLOOKUP(C{r},$C$2:$D$31,2,FALSE)+MATCH(A{r},$A$2:$A$31,0)")),
            ("O", format!("=SUM({r}:{r})-SUM(O{r}:XFD{r})+COUNT($A:$A)")),
            ("P", format!("=OFFSET(A{r},-1,1)+INDEX($A$2:$B$31,ROW()-1,2)")),
            ("Q", format!("=IFERROR(XLOOKUP(A{r},$A$2:$A$31,$B$2:$B$31),0)+(A{r}:B{r} B{r}:C{r})")),
            ("R", "=Above".to_string()),
            ("S", format!("=COUNTIF(A$2:A{r},A{r})")),
        ]
    }));
    p.calculate("the first calculation");
    // 30 rows of 16 columns, and the 31 of the other sheet: all but the first of each shape.
    assert_eq!(p.sharing(), 16 * 29 + 30);
    assert_eq!(p.value(0, "D5"), Value::Number(4.0 * 1.25));
    for (c, v) in [("A7", "9"), ("B1", "5"), ("A1", "3"), ("C9", "y"), ("B31", "40"), ("A2", "8")] {
        p.edit(0, c, v);
    }
    p.edit(1, "B4", "1000");
    p.edit(1, "A1", "-1");
}

#[test]
fn arrays_tables_and_criteria_calculate_as_their_own_trees_do() {
    let mut wb = Workbook::new();
    let column = |n: &str| TableColumn { name: n.to_string(), totals: TotalsFn::None, totals_label: None, formula: None, unique_name: None, xml: None };
    wb.sheet_mut(0).unwrap().tables.push(Table {
        id: 1,
        name: "Sales".into(),
        range: RangeRef::parse("A1:D31").unwrap(),
        header_row: true,
        totals_row: false,
        columns: vec![column("Qty"), column("Price"), column("Kind"), column("Total")],
        style: String::new(),
        banded_rows: false,
        banded_cols: false,
        first_col: false,
        last_col: false,
        filter_button: true,
        filter: Vec::new(),
        table_type: None,
        connection_id: None,
    });
    let mut p = Pair::new(wb);
    p.all(&[(0, "A1".into(), "Qty".into()), (0, "B1".into(), "Price".into()), (0, "C1".into(), "Kind".into()), (0, "D1".into(), "Total".into())]);
    p.all(&rows(&|r| {
        vec![
            ("D", "=[@Qty]*[@Price]".to_string()),
            ("F", format!("=Sales[@Qty]+SUM(Sales[Price])+A{r}")),
            ("G", format!("=SUM(A{r}:B{r}*{{1,2}})")),
            ("H", format!("=@A$2:A$31+A{r}")),
        ]
    }));
    // Dynamic arrays one below the other, legacy array formulas, and database functions whose
    // criteria are formulas of one shape.
    for (i, r) in [35u32, 40, 45].iter().enumerate() {
        p.put(0, &format!("F{r}"), &format!("=SEQUENCE(3)*A{}", r - 30));
        p.put(0, &format!("G{r}"), &format!("=SUM(F{r}#)+ROWS(F{r}#)"));
        p.put(0, &format!("H{r}:I{}", r + 1), &format!("=A{}:B{}*2", r - 30, r - 29));
        p.put(0, &format!("K{}", 34 + 3 * i), "Qty");
        p.put(0, &format!("K{}", 35 + 3 * i), &format!("=A2>{i}+B{}", 2 + i));
        p.put(0, &format!("L{}", 35 + 3 * i), &format!("=DSUM($A$1:$D$31,\"Price\",K{}:K{})", 34 + 3 * i, 35 + 3 * i));
    }
    p.calculate("the first calculation");
    assert!(p.sharing() >= 4 * 29 + 2 * 4, "{} formulas share", p.sharing());
    assert_eq!(p.value(0, "D5"), Value::Number(4.0 * 1.25));
    assert_eq!(p.value(0, "G35"), Value::Number(4.0 * 6.0 + 3.0));
    for (c, v) in [("A5", "7"), ("B2", "9"), ("A10", "0"), ("B6", "3.5")] {
        p.edit(0, c, v);
    }
}

#[test]
fn what_a_formula_reads_follows_its_shift() {
    // The graph of a shared tree: an edit calculates the formulas of the rows that read the cell,
    // and no others.
    let mut p = Pair::new(Workbook::new());
    for r in 1..=200u32 {
        p.put(0, &format!("A{r}"), &format!("{r}"));
        p.put(0, &format!("B{r}"), &format!("=A{r}*2"));
        p.put(0, &format!("C{r}"), &format!("=B{r}+$A$1"));
    }
    p.calculate("the first calculation");
    assert_eq!(p.sharing(), 2 * 199);
    p.edit(0, "A150", "1000");
    assert_eq!((p.calc.0.last_recalc_cells, p.calc.1.last_recalc_cells), (2, 2));
    assert_eq!(p.value(0, "C150"), Value::Number(2001.0));
    p.edit(0, "A1", "5");
    assert_eq!((p.calc.0.last_recalc_cells, p.calc.1.last_recalc_cells), (201, 201));
    assert_eq!(p.value(0, "C200"), Value::Number(405.0));
}
