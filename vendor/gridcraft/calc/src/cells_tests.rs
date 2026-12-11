//! xljs: the engine over cells it does not hold itself. This file is xljs's.
//!
//! `MapBook` is a second implementation of [`Cells`], as unlike the model's own as a host's is:
//! the cells are in hash maps, their values in a type of its own (converted for each visit), and
//! its outline is a workbook without a single cell. The same edits and calculations run on it
//! and on a `Workbook`, and every cell must show the same.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use gridcraft_core::{Array, CellError, CellRef, RangeRef, Value};
use gridcraft_formula::Expr;
use gridcraft_model::{Cell, Formula, Sheet, Workbook};

use crate::cells::{CellView, Cells, FormulaData};
use crate::{Calc, Key};

/// A value as `MapBook` keeps it.
#[derive(Clone, Debug, PartialEq)]
enum Plain {
    Number(f64),
    Text(String),
    Logical(bool),
    Error(CellError),
}

fn plain(v: &Value) -> Option<Plain> {
    match v {
        Value::Empty => None,
        Value::Number(n) => Some(Plain::Number(*n)),
        Value::Text(t) => Some(Plain::Text(t.to_string())),
        Value::Bool(b) => Some(Plain::Logical(*b)),
        Value::Error(e) => Some(Plain::Error(*e)),
        // No cell holds an array: the engine stores its first value and spills the rest.
        Value::Array(_) => Some(Plain::Error(CellError::Value)),
    }
}

fn value(p: Option<&Plain>) -> Value {
    match p {
        None => Value::Empty,
        Some(Plain::Number(n)) => Value::Number(*n),
        Some(Plain::Text(t)) => Value::text(t.as_str()),
        Some(Plain::Logical(b)) => Value::Bool(*b),
        Some(Plain::Error(e)) => Value::Error(*e),
    }
}

/// A formula as `MapBook` keeps it.
struct Rule {
    source: String,
    tree: Option<Arc<Expr>>,
    entered_in: Option<RangeRef>,
}

impl FormulaData for Rule {
    fn expr(&self) -> Option<Arc<Expr>> {
        self.tree.clone()
    }
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.source)
    }
    fn array(&self) -> Option<RangeRef> {
        self.entered_in
    }
}

#[derive(Default)]
struct Slot {
    value: Option<Plain>,
    rule: Option<Rule>,
}

struct MapBook {
    outline: Workbook,
    slots: HashMap<Key, Slot>,
    /// `None`: an empty value, spilled like any other.
    spilled: HashMap<Key, Option<Plain>>,
    areas: HashMap<Key, RangeRef>,
}

impl MapBook {
    fn visit(&self, k: Key, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) -> bool {
        let Some(slot) = self.slots.get(&k) else { return true };
        let v = value(slot.value.as_ref());
        f(k.1, CellView { value: &v, formula: slot.rule.as_ref().map(|r| r as &dyn FormulaData), python: false })
    }

    /// The stored cells of `sheet` that `keep` takes, row by row.
    fn ordered(&self, sheet: usize, keep: impl Fn(CellRef) -> bool) -> Vec<CellRef> {
        let mut at: Vec<CellRef> = self.slots.keys().filter(|k| k.0 == sheet && keep(k.1)).map(|k| k.1).collect();
        at.sort();
        at
    }
}

impl Cells for MapBook {
    fn outline(&self) -> &Workbook {
        &self.outline
    }
    fn cell(&self, sheet: usize, c: CellRef, f: &mut dyn FnMut(CellView<'_>)) {
        self.visit((sheet, c), &mut |_, view| {
            f(view);
            true
        });
    }
    fn walk(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
        for c in self.ordered(sheet, |c| range.contains(c)) {
            if !self.visit((sheet, c), f) {
                break;
            }
        }
    }
    fn used_range(&self, sheet: usize) -> Option<RangeRef> {
        let cells = self.slots.keys().filter(|k| k.0 == sheet).map(|k| RangeRef::new(k.1, k.1));
        let areas = self.areas.iter().filter(|(k, _)| k.0 == sheet).map(|(_, r)| *r);
        cells.chain(areas).reduce(|a, b| a.union(&b))
    }
    fn spilled(&self, sheet: usize, c: CellRef) -> Option<Value> {
        self.spilled.get(&(sheet, c)).map(|p| value(p.as_ref()))
    }
    fn walk_spilled(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, &Value) -> bool) {
        let mut at: Vec<CellRef> = self.spilled.keys().filter(|k| k.0 == sheet && range.contains(k.1)).map(|k| k.1).collect();
        at.sort();
        for c in at {
            if !f(c, &value(self.spilled.get(&(sheet, c)).and_then(Option::as_ref))) {
                break;
            }
        }
    }
    fn spill_area(&self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        self.areas.get(&(sheet, anchor)).copied()
    }
    fn walk_spill_areas(&self, sheet: usize, f: &mut dyn FnMut(CellRef, RangeRef) -> bool) {
        let mut all: Vec<(CellRef, RangeRef)> = self.areas.iter().filter(|(k, _)| k.0 == sheet).map(|(k, r)| (k.1, *r)).collect();
        all.sort_by_key(|(anchor, _)| *anchor);
        for (anchor, area) in all {
            if !f(anchor, area) {
                break;
            }
        }
    }
    fn set_value(&mut self, sheet: usize, c: CellRef, v: Value) -> Option<bool> {
        let slot = self.slots.get_mut(&(sheet, c))?;
        let new = plain(&v);
        let changed = slot.value != new;
        slot.value = new;
        Some(changed)
    }
    fn set_formula(&mut self, sheet: usize, c: CellRef, formula: Formula) -> bool {
        let Some(slot) = self.slots.get_mut(&(sheet, c)) else { return false };
        slot.rule = Some(Rule { tree: formula.expr_arc(), source: formula.text, entered_in: formula.array });
        true
    }
    fn set_spill(&mut self, sheet: usize, anchor: CellRef, area: RangeRef, values: &Array) {
        for (i, c) in area.iter().enumerate().skip(1) {
            self.spilled.insert((sheet, c), values.data.get(i).and_then(plain));
        }
        self.areas.insert((sheet, anchor), area);
    }
    fn remove_spill(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        let area = self.areas.remove(&(sheet, anchor))?;
        self.spilled.retain(|k, _| k.0 != sheet || !area.contains(k.1));
        Some(area)
    }
    fn clear_spills(&mut self, sheet: usize) {
        self.spilled.retain(|k, _| k.0 != sheet);
        self.areas.retain(|k, _| k.0 != sheet);
    }
}

/// What the test does to either book.
trait Edit: Cells + Sized {
    fn new_book() -> Self;
    /// A formula (`=`), a legacy array formula (`{=...}` over `array`), a number, text, or
    /// nothing (the cell is removed).
    fn put(&mut self, sheet: usize, at: CellRef, input: &str, array: Option<RangeRef>);
}

fn two_sheets() -> Workbook {
    let mut wb = Workbook::new();
    wb.sheets.push(Arc::new(Sheet::new("Data")));
    wb
}

impl Edit for Workbook {
    fn new_book() -> Self {
        two_sheets()
    }
    fn put(&mut self, sheet: usize, at: CellRef, input: &str, array: Option<RangeRef>) {
        let Some(sh) = self.sheet_mut(sheet) else { return };
        if input.is_empty() {
            sh.cells.remove(at);
        } else if input.starts_with('=') {
            sh.cells.set(at, Cell::formula(Formula { array, ..Formula::new(input) }));
        } else {
            sh.cells.set(at, Cell::value(input.parse().map_or_else(|_| Value::text(input), Value::Number)));
        }
    }
}

impl Edit for MapBook {
    fn new_book() -> Self {
        MapBook { outline: two_sheets(), slots: HashMap::new(), spilled: HashMap::new(), areas: HashMap::new() }
    }
    fn put(&mut self, sheet: usize, at: CellRef, input: &str, array: Option<RangeRef>) {
        if input.is_empty() {
            self.slots.remove(&(sheet, at));
        } else if let Some(body) = input.strip_prefix('=') {
            let tree = gridcraft_formula::parse(body).ok().map(Arc::new);
            let source = tree.as_ref().map_or_else(|| body.to_string(), |e| gridcraft_formula::print(e));
            self.slots.insert((sheet, at), Slot { value: None, rule: Some(Rule { source, tree, entered_in: array }) });
        } else {
            let value = Some(input.parse().map_or_else(|_| Plain::Text(input.to_string()), Plain::Number));
            self.slots.insert((sheet, at), Slot { value, rule: None });
        }
    }
}

fn at(s: &str) -> CellRef {
    CellRef::parse(s).unwrap_or_default()
}

/// What every cell of both sheets' first rows and columns shows.
fn shown<B: Cells>(book: &B) -> Vec<(usize, String, Value)> {
    let mut out = Vec::new();
    for sheet in 0..2 {
        for c in RangeRef::new(CellRef::new(0, 0), CellRef::new(24, 20)).iter() {
            let v = book.value(sheet, c);
            if !v.is_empty() {
                out.push((sheet, c.to_string(), v));
            }
        }
    }
    out
}

/// A full calculation and then edits calculated one batch at a time; what the book shows after
/// each, with the cells the engine says it changed and its other counts.
fn story<B: Edit>() -> Vec<(&'static str, Vec<(usize, String, Value)>, String)> {
    let mut book = B::new_book();
    let mut calc = Calc::new();
    calc.fixed_now = Some(46_000.0);
    let mut steps = Vec::new();
    let mut snap = |name: &'static str, book: &B, calc: &mut Calc| {
        let mut changes = calc.changes.replace(Vec::new()).unwrap_or_default();
        changes.sort_by_key(|(s, r)| (*s, r.start, r.end));
        changes.dedup();
        let mut circular = calc.circular.clone();
        circular.sort();
        steps.push((name, shown(book), format!("{changes:?} {circular:?} {}", calc.last_recalc_cells)));
    };
    for r in 0..10u32 {
        book.put(0, CellRef::new(r, 0), &format!("{}", (r * 7) % 10 + 1), None);
        book.put(0, CellRef::new(r, 1), &format!("{}", r + 1), None);
        book.put(0, CellRef::new(r, 2), ["pear", "apple", "fig"][r as usize % 3], None);
        book.put(1, CellRef::new(r, 0), &format!("{}", r * 100), None);
    }
    let formulas = [
        // Read out of order: the first of a row-major pass needs the ones below and beside it.
        ("E1", "=E2+1"),
        ("E2", "=E3+J9"),
        ("E3", "=D1+Data!C1"),
        // Blocks: summed from the constants, read as arrays, and trimmed to the used range.
        ("D1", "=SUM(A1:B10)"),
        ("D2", "=SUMPRODUCT(A1:A10*B1:B10)"),
        ("D3", "=AVERAGE(A:A)+COUNTA(C:C)"),
        ("D4", "=COUNTIF(A1:B10,\">3\")"),
        ("D5", "=SUM(Data!A:A)+MAX(Data!1:1)"),
        ("D6", "=SUBTOTAL(9,D1:D5)"),
        ("D7", "=SUBTOTAL(9,D1:D6)&FORMULATEXT(D1)&ISFORMULA(D1)&ISFORMULA(A1)"),
        ("D8", "=VLOOKUP(\"fig\",C1:D10,2,FALSE)+MATCH(10,B1:B10,0)"),
        // Spills, and formulas that read them.
        ("F1", "=SEQUENCE(4,2)"),
        ("H1", "=SUM(F1#)"),
        ("H2", "=G3*2+SUM(F1:G4)"),
        ("I1", "=SORT(A1:A10)"),
        ("H3", "=ROWS(I1#)+INDEX(I1#,3)"),
        ("H4", "=SUM(INDIRECT(\"F2:G3\"))"),
        // A spill with a value in its way, a formula that does not parse, a loop.
        ("J1", "=SEQUENCE(3)"),
        ("J9", "=SUM(J2:J3)"),
        ("K1", "=SUM("),
        ("L1", "=L2+1"),
        ("L2", "=L1+1"),
    ];
    for (c, f) in formulas {
        book.put(0, at(c), f, None);
    }
    book.put(0, at("J2"), "50", None);
    book.put(0, at("M1"), "=A1:A3*2", Some(RangeRef::new(at("M1"), at("M4"))));
    book.put(1, at("C1"), "=SUM(Sheet1!F1#)", None);
    book.put(1, at("C3"), "=TRANSPOSE(Sheet1!F1:G2)", None);
    // An array with blank cells in it (they are spilled too), and one that would spill over it.
    book.put(1, at("F8"), "=PIVOTBY(Sheet1!C1:C10,Sheet1!B1:B10,Sheet1!A1:A10,SUM)", None);
    book.put(1, at("E9"), "=SEQUENCE(1,3)", None);
    calc.changes = Some(Vec::new());
    calc.recalc_all_in(&mut book);
    snap("all", &book, &mut calc);
    // A constant under the blocks and the sort; the formula that does not parse, entered again.
    book.put(0, at("A1"), "40", None);
    calc.cells_changed_in(&mut book, &[(0, at("A1")), (0, at("K1"))]);
    snap("a value", &book, &mut calc);
    // The spill shrinks; the value in the other's way goes; one that parses replaces the bad one.
    book.put(0, at("F1"), "=SEQUENCE(2,2,10)", None);
    book.put(0, at("J2"), "", None);
    book.put(0, at("K1"), "=H1+H3", None);
    calc.cells_changed_in(&mut book, &[(0, at("F1")), (0, at("J2")), (0, at("K1"))]);
    snap("spills", &book, &mut calc);
    // A paste of more cells than the spill areas are walked for, one of them into a spill.
    let pasted: Vec<Key> = (0..20u32).map(|i| (0, CellRef::new(12 + i / 10, i % 10))).chain([(0, at("I4"))]).collect();
    for k in &pasted {
        book.put(k.0, k.1, "3", None);
    }
    calc.cells_changed_in(&mut book, &pasted);
    snap("a paste", &book, &mut calc);
    // A spilling formula becomes a constant, the loop is broken, and a value on the other sheet.
    book.put(0, at("I1"), "7", None);
    book.put(0, at("I4"), "", None);
    book.put(0, at("L2"), "5", None);
    book.put(1, at("A3"), "1", None);
    calc.cells_changed_in(&mut book, &[(0, at("I1")), (0, at("I4")), (0, at("L2")), (1, at("A3"))]);
    snap("constants", &book, &mut calc);
    // A value entered again as it was: the arrays that read it are laid out as before, blanks
    // and all, so nothing is reported as changed.
    book.put(0, at("C1"), "pear", None);
    calc.cells_changed_in(&mut book, &[(0, at("C1"))]);
    snap("the same value", &book, &mut calc);
    // Everything again, from the spills laid out so far.
    calc.recalc_all_in(&mut book);
    snap("all again", &book, &mut calc);
    let probe = crate::recalc::evaluate_in(&book, 1, at("E5"), "=SUM(Sheet1!F1#)+Sheet1!D1+A3+ROWS(C3#)");
    steps.push(("evaluate", vec![(1, "E5".to_string(), probe)], String::new()));
    steps
}

#[test]
fn the_engine_calculates_cells_it_does_not_hold() {
    let (model, map) = (story::<Workbook>(), story::<MapBook>());
    assert_eq!(model.len(), map.len());
    for (a, b) in model.iter().zip(&map) {
        assert_eq!(a.1, b.1, "{}: what the cells show", a.0);
        assert_eq!(a.2, b.2, "{}: what the engine reports", a.0);
    }
    // The story is the one it is meant to be.
    let cell = |step: usize, sheet: usize, name: &str| {
        let found = model.get(step).and_then(|s| s.1.iter().find(|(si, c, _)| *si == sheet && c == name));
        found.map_or(Value::Empty, |(_, _, v)| v.clone())
    };
    assert_eq!(cell(0, 0, "D1"), Value::Number(110.0));
    assert_eq!(cell(0, 0, "G4"), Value::Number(8.0), "a spilled value");
    assert_eq!(cell(0, 0, "H1"), Value::Number(36.0));
    assert_eq!(cell(0, 0, "J1"), Value::Error(CellError::Spill));
    assert_eq!(cell(0, 0, "L1"), Value::Error(CellError::Circ));
    assert_eq!(cell(0, 0, "M4"), Value::Error(CellError::NA), "a legacy array formula fills the range it was entered in");
    assert_eq!(cell(0, 0, "E1"), Value::Number(110.0 + 36.0 + 50.0 + 1.0), "read on demand, out of order");
    assert_eq!(cell(0, 1, "D4"), Value::Number(4.0), "a spill on the other sheet");
    assert_eq!(cell(1, 0, "D1"), Value::Number(149.0));
    assert_eq!(cell(1, 0, "K1"), Value::Error(CellError::Name));
    assert_eq!(cell(2, 0, "J3"), Value::Number(3.0), "the spill is laid out once nothing is in its way");
    assert_eq!(cell(2, 0, "G4"), Value::Empty, "the smaller spill left the cell");
    assert_eq!(cell(3, 0, "I1"), Value::Error(CellError::Spill), "a pasted value blocks the spill");
    assert_eq!(cell(4, 0, "I2"), Value::Empty);
    assert_eq!(cell(4, 0, "L1"), Value::Number(6.0));
    assert_eq!(cell(0, 1, "G9"), Value::Empty, "a blank cell of the pivot");
    assert_eq!(cell(0, 1, "E9"), Value::Error(CellError::Spill));
    assert!(model.get(5).is_some_and(|s| s.2.starts_with("[] ")), "{:?}", model.get(5).map(|s| &s.2));
    assert_eq!(model.get(4).map(|s| &s.1), model.get(6).map(|s| &s.1), "calculating everything again changes nothing");
}

/// What the provided methods of [`Cells`] work out is what the model's own lookups give.
#[test]
fn the_provided_lookups_agree_with_the_models() {
    let mut wb = Workbook::new();
    wb.put(0, at("A1"), "=SEQUENCE(2)", None);
    wb.put(0, at("B1"), "=SUM(", None);
    wb.put(0, at("C1"), "text", None);
    wb.put(0, at("D1"), "=A1:A2", Some(RangeRef::new(at("D1"), at("D2"))));
    Calc::new().recalc_all(&mut wb);
    /// The workbook through the required methods only.
    struct Bare(Workbook);
    impl Cells for Bare {
        fn outline(&self) -> &Workbook {
            &self.0
        }
        fn cell(&self, sheet: usize, c: CellRef, f: &mut dyn FnMut(CellView<'_>)) {
            self.0.cell(sheet, c, f);
        }
        fn walk(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
            self.0.walk(sheet, range, f);
        }
        fn used_range(&self, sheet: usize) -> Option<RangeRef> {
            Cells::used_range(&self.0, sheet)
        }
        fn spilled(&self, sheet: usize, c: CellRef) -> Option<Value> {
            self.0.spilled(sheet, c)
        }
        fn walk_spilled(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, &Value) -> bool) {
            self.0.walk_spilled(sheet, range, f);
        }
        fn spill_area(&self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
            self.0.spill_area(sheet, anchor)
        }
        fn walk_spill_areas(&self, sheet: usize, f: &mut dyn FnMut(CellRef, RangeRef) -> bool) {
            self.0.walk_spill_areas(sheet, f);
        }
        fn set_value(&mut self, sheet: usize, c: CellRef, value: Value) -> Option<bool> {
            self.0.set_value(sheet, c, value)
        }
        fn set_formula(&mut self, sheet: usize, c: CellRef, formula: Formula) -> bool {
            self.0.set_formula(sheet, c, formula)
        }
        fn set_spill(&mut self, sheet: usize, anchor: CellRef, area: RangeRef, values: &Array) {
            self.0.set_spill(sheet, anchor, area, values);
        }
        fn remove_spill(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
            self.0.remove_spill(sheet, anchor)
        }
        fn clear_spills(&mut self, sheet: usize) {
            self.0.clear_spills(sheet);
        }
    }
    let bare = Bare(wb.clone());
    let mut walked = Vec::new();
    bare.walk_sheet(0, &mut |c, _| {
        walked.push(c);
        true
    });
    assert_eq!(walked, [at("A1"), at("B1"), at("C1"), at("D1")]);
    for name in ["A1", "A2", "B1", "C1", "D1", "D2", "E9"] {
        let c = at(name);
        let cell = wb.sheet(0).and_then(|s| s.cell(c));
        assert_eq!(bare.value(0, c), wb.sheet(0).map(|s| s.value(c)).unwrap_or_default(), "{name}");
        assert_eq!(bare.value(0, c), wb.value(0, c), "{name}");
        assert_eq!(bare.stored(0, c), cell.map(|x| x.value.clone()), "{name}");
        assert_eq!(bare.has_content(0, c), cell.is_some_and(Cell::has_content), "{name}");
        assert_eq!(bare.has_formula(0, c), cell.is_some_and(|x| x.formula.is_some()), "{name}");
        assert_eq!(bare.formula_expr(0, c), cell.and_then(|x| x.formula.as_ref()).and_then(|f| f.expr_arc()), "{name}");
        assert_eq!(bare.formula_text(0, c), cell.and_then(|x| x.formula.as_ref()).map(|f| f.text.clone()), "{name}");
        assert_eq!(bare.formula_array(0, c), cell.and_then(|x| x.formula.as_ref()).and_then(|f| f.array), "{name}");
    }
    assert_eq!(bare.value(0, at("A2")), Value::Number(2.0));
    assert!(bare.has_formula(0, at("B1")) && bare.formula_expr(0, at("B1")).is_none());
    assert_eq!(bare.value(5, at("A1")), Value::Empty, "a sheet that does not exist has no cells");
}

/// Probe: the cost of the paths that read and write cells.
/// `cargo test -p gridcraft-calc --release -- --ignored --nocapture cell_access_probe`
#[test]
#[ignore]
#[allow(clippy::disallowed_methods)]
fn cell_access_probe() {
    use std::time::Instant;
    fn best(n: usize, mut f: impl FnMut() -> std::time::Duration) -> std::time::Duration {
        (0..n).map(|_| f()).min().unwrap_or_default()
    }
    let put = |wb: &mut Workbook, r: u32, c: u32, text: &str| {
        let cell = if text.starts_with('=') { Cell::formula(Formula::new(text)) } else { Cell::value(Value::Number(text.parse().unwrap())) };
        wb.sheet_mut(0).unwrap().cells.set(CellRef::new(r, c), cell);
    };
    // Rows of six numbers and a SUM of each; a running total down a column.
    let rows = 200_000u32;
    let mut wb = Workbook::new();
    for r in 0..rows {
        for c in 0..6 {
            put(&mut wb, r, c, &format!("{}", r % 97 + c));
        }
        put(&mut wb, r, 6, &format!("=SUM(A{0}:F{0})", r + 1));
        put(&mut wb, r, 7, &if r == 0 { "=G1".to_string() } else { format!("=H{}+G{}", r, r + 1) });
    }
    let mut calc = Calc::new();
    let t = best(5, || {
        let s = Instant::now();
        calc.rebuild(&wb);
        s.elapsed()
    });
    eprintln!("rebuild, 400k formulas: {t:?}");
    let t = best(5, || {
        let s = Instant::now();
        calc.recalc_all(&mut wb);
        s.elapsed()
    });
    eprintln!("recalc_all, 400k formulas: {t:?}");
    let changed: Vec<(usize, CellRef)> = (0..rows).map(|r| (0, CellRef::new(r, 2))).collect();
    let mut n = 0.0;
    let t = best(5, || {
        n += 1.0;
        for k in &changed {
            wb.sheet_mut(0).unwrap().cells.set(k.1, Cell::value(Value::Number(n)));
        }
        let s = Instant::now();
        calc.cells_changed(&mut wb, &changed);
        s.elapsed()
    });
    eprintln!("cells_changed, 200k values: {t:?}");
    let t = best(9, || {
        n += 1.0;
        put(&mut wb, 0, 0, &format!("{n}"));
        let s = Instant::now();
        calc.cells_changed(&mut wb, &[(0, CellRef::new(0, 0))]);
        s.elapsed()
    });
    eprintln!("cells_changed, one value above a 200k chain: {t:?}");
    // Growing sums, arrays read whole, and lookups.
    let mut wb = Workbook::new();
    let rows = 4_000u32;
    for r in 0..rows {
        put(&mut wb, r, 0, &format!("{}", (r * 7919) % 1000));
        put(&mut wb, r, 1, &format!("=SUM(A$1:A{})", r + 1));
        put(&mut wb, r, 2, &format!("=SUMPRODUCT(A$1:A${rows}*2)"));
        put(&mut wb, r, 3, &format!("=COUNTIF(A$1:A${rows},A{})", r + 1));
        put(&mut wb, r, 4, &format!("=MATCH(A{},B$1:B${rows},0)", r + 1));
    }
    let mut calc = Calc::new();
    let t = best(5, || {
        let s = Instant::now();
        calc.recalc_all(&mut wb);
        s.elapsed()
    });
    eprintln!("recalc_all, 16k range formulas over 4k rows: {t:?}");
    // A large spill laid out, laid out again unchanged, and read.
    let mut wb = Workbook::new();
    put(&mut wb, 0, 0, "=SEQUENCE(1000,500)");
    put(&mut wb, 0, 600, "=SUM(A1:SF1000)");
    put(&mut wb, 1, 600, "=COUNT(A1#)");
    let mut calc = Calc::new();
    let s = Instant::now();
    calc.recalc_all(&mut wb);
    eprintln!("recalc_all, a 500k spill, first: {:?}", s.elapsed());
    let t = best(5, || {
        let s = Instant::now();
        calc.recalc_all(&mut wb);
        s.elapsed()
    });
    eprintln!("recalc_all, a 500k spill, again: {t:?}");
    let t = best(5, || {
        let s = Instant::now();
        calc.cells_changed(&mut wb, &[(0, CellRef::new(0, 0))]);
        s.elapsed()
    });
    eprintln!("cells_changed, the anchor of a 500k spill: {t:?}");
    assert_eq!(wb.sheet(0).map(|s| s.value(CellRef::new(1, 600))), Some(Value::Number(500_000.0)));
}
