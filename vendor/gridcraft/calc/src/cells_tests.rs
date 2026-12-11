//! xljs: the engine over cells it does not hold itself. This file is xljs's.
//!
//! `MapBook` is a second implementation of [`Cells`] and [`Outline`], as unlike the model's own
//! as a host's is: the cells are in hash maps, their values in a type of its own (converted for
//! each visit), and what is not a cell (sheets, names, a table, merged cells, hidden rows,
//! formats, settings) is in a `Plan` of its own: it holds no `Workbook` and no `Sheet`. The same
//! edits and calculations run on it and on a `Workbook`, and every cell must show the same.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gridcraft_core::{Array, CellError, CellRef, DateSystem, RangeRef, Value};
use gridcraft_formula::Expr;
use gridcraft_model::{
    CalcSettings, Cell, DefinedName, FilterCriterion, Formula, NumFmt, PhoneticRun, PhoneticString, Sheet, StyleId, Table, TableColumn, TotalsFn,
    Workbook,
};

use crate::cells::{CellView, Cells, FormulaData};
use crate::{Calc, Key, Outline};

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

/// A table as `MapBook` keeps it: the `Table` the engine reads is built for each call.
struct Grid {
    sheet: usize,
    name: &'static str,
    range: RangeRef,
    columns: Vec<&'static str>,
}

/// What `MapBook` knows of its workbook apart from the cells.
#[derive(Default)]
struct Plan {
    sheets: Vec<&'static str>,
    /// Name, scope, formula.
    names: Vec<(&'static str, Option<usize>, &'static str)>,
    grids: Vec<Grid>,
    merged: Vec<(usize, RangeRef)>,
    hidden_rows: HashSet<(usize, u32)>,
    /// The rows (sheet, first, last) a filter with a criterion may hide.
    filter_rows: Vec<(usize, u32, u32)>,
    /// Column widths in characters; 8.43 for the others.
    widths: HashMap<(usize, u32), f64>,
    protected: HashSet<usize>,
    formats: HashMap<Key, &'static str>,
    unlocked: HashSet<Key>,
    concealed: HashSet<Key>,
    round_as_shown: bool,
    file: Option<PathBuf>,
    /// Text, its reading.
    readings: Vec<(&'static str, &'static str)>,
}

struct MapBook {
    plan: Plan,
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

/// The table of the story, as the model has it. The engine reads its range, its header and
/// totals rows and its columns.
fn sales(name: &str, range: RangeRef, columns: &[&str], filter: Vec<(u32, FilterCriterion)>) -> Table {
    let column = |name: &&str| TableColumn { name: name.to_string(), totals: TotalsFn::None, totals_label: None, formula: None, unique_name: None, xml: None };
    Table {
        id: 1,
        name: name.to_string(),
        range,
        header_row: true,
        totals_row: false,
        columns: columns.iter().map(column).collect(),
        style: String::new(),
        banded_rows: false,
        banded_cols: false,
        first_col: false,
        last_col: false,
        filter_button: true,
        filter,
        table_type: None,
        connection_id: None,
    }
}

impl Plan {
    fn exists(&self, sheet: usize) -> bool {
        sheet < self.sheets.len()
    }
    fn table_of(&self, g: &Grid) -> Table {
        sales(g.name, g.range, &g.columns, Vec::new())
    }
}

impl Outline for MapBook {
    fn sheet_count(&self) -> usize {
        self.plan.sheets.len()
    }
    fn sheet_index(&self, name: &str) -> Option<usize> {
        self.plan.sheets.iter().position(|s| s.eq_ignore_ascii_case(name))
    }
    fn sheet_name(&self, sheet: usize) -> Option<Cow<'_, str>> {
        self.plan.sheets.get(sheet).map(|s| Cow::Borrowed(*s))
    }
    fn date_system(&self) -> DateSystem {
        DateSystem::default()
    }
    fn calc_settings(&self) -> CalcSettings {
        CalcSettings { precision_as_displayed: self.plan.round_as_shown, ..CalcSettings::default() }
    }
    fn name(&self, name: &str, sheet: usize) -> Option<Cow<'_, DefinedName>> {
        let names = &self.plan.names;
        let found = |scope: Option<usize>| names.iter().find(|n| n.1 == scope && n.0.eq_ignore_ascii_case(name));
        let (name, scope, formula) = found(Some(sheet)).or_else(|| found(None))?;
        Some(Cow::Owned(DefinedName { name: name.to_string(), scope: *scope, formula: formula.to_string(), comment: String::new(), hidden: false }))
    }
    fn table(&self, name: &str) -> Option<(usize, Cow<'_, Table>)> {
        let g = self.plan.grids.iter().find(|g| g.name.eq_ignore_ascii_case(name))?;
        Some((g.sheet, Cow::Owned(self.plan.table_of(g))))
    }
    fn table_at(&self, sheet: usize, c: CellRef) -> Option<Cow<'_, Table>> {
        let g = self.plan.grids.iter().find(|g| g.sheet == sheet && g.range.contains(c))?;
        Some(Cow::Owned(self.plan.table_of(g)))
    }
    fn merged_in(&self, sheet: usize, range: RangeRef) -> bool {
        self.plan.merged.iter().any(|(s, m)| *s == sheet && m.intersects(&range))
    }
    fn row_hidden(&self, sheet: usize, row: u32) -> bool {
        self.plan.hidden_rows.contains(&(sheet, row))
    }
    fn row_filtered(&self, sheet: usize, row: u32) -> bool {
        self.row_hidden(sheet, row) && self.plan.filter_rows.iter().any(|(s, first, last)| *s == sheet && (*first..=*last).contains(&row))
    }
    fn column_width(&self, sheet: usize, col: u32) -> f64 {
        self.plan.widths.get(&(sheet, col)).copied().unwrap_or(8.43)
    }
    fn sheet_protected(&self, sheet: usize) -> bool {
        self.plan.protected.contains(&sheet)
    }
    fn number_format(&self, sheet: usize, c: CellRef) -> Cow<'_, str> {
        let general = if self.plan.exists(sheet) { "General" } else { "" };
        Cow::Borrowed(self.plan.formats.get(&(sheet, c)).copied().unwrap_or(general))
    }
    fn cell_locked(&self, sheet: usize, c: CellRef) -> bool {
        self.plan.exists(sheet) && !self.plan.unlocked.contains(&(sheet, c))
    }
    fn formula_hidden(&self, sheet: usize, c: CellRef) -> bool {
        self.plan.concealed.contains(&(sheet, c))
    }
    fn source_path(&self) -> Option<&Path> {
        self.plan.file.as_deref()
    }
    fn phonetic(&self, text: &str) -> Option<Cow<'_, PhoneticString>> {
        let (text, reading) = self.plan.readings.iter().find(|r| r.0 == text)?;
        let end = text.encode_utf16().count() as u32;
        Some(Cow::Owned(PhoneticString { text: text.to_string(), runs: vec![PhoneticRun { start: 0, end, text: reading.to_string() }], props: None }))
    }
}

impl Cells for MapBook {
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

const SALES: &[&str] = &["Item", "Price", "Double", "Note"];
const FILE: &str = "/books/budget.xlsx";

fn range(s: &str) -> RangeRef {
    RangeRef::parse(s).unwrap_or(RangeRef::cell(CellRef::new(0, 0)))
}

/// Two sheets, `Sheet1` and `Data`, with what the story asks the outline for: names of the
/// workbook and of a sheet, a filtered table, merged cells, a row the filter hides and one
/// hidden by hand, a hidden and a wide column, formats, a protected sheet with a hidden formula,
/// precision as displayed, a file name and a reading. `MapBook::new_book` has the same.
fn two_sheets() -> Workbook {
    let mut wb = Workbook::new();
    wb.sheets.push(Arc::new(Sheet::new("Data")));
    let name = |name: &str, scope, formula: &str| DefinedName { name: name.into(), scope, formula: formula.into(), comment: String::new(), hidden: false };
    wb.names = vec![name("Rate", None, "0.5"), name("First", None, "$A$1"), name("Top", Some(1), "$A$2")];
    wb.calc.precision_as_displayed = true;
    wb.source_path = Some(FILE.into());
    wb.phonetics.push(PhoneticString { text: "東京".into(), runs: vec![PhoneticRun { start: 0, end: 2, text: "トウキョウ".into() }], props: None });
    let format = |wb: &mut Workbook, code: &str| wb.styles.derive(StyleId::DEFAULT, |s| s.num_fmt = NumFmt::new(code));
    let (fixed, date, tenths) = (format(&mut wb, "0.00"), format(&mut wb, "yyyy/mm/dd"), format(&mut wb, "0.0"));
    let unlocked = wb.styles.derive(StyleId::DEFAULT, |s| s.protection.locked = false);
    let concealed = wb.styles.derive(StyleId::DEFAULT, |s| s.protection.hidden = true);
    if let Some(sh) = wb.sheet_mut(0) {
        let filter = vec![(0, FilterCriterion::Values { values: vec!["a".into()], blanks: false })];
        sh.tables.push(sales("Sales", range("O1:R5"), SALES, filter));
        sh.merges.push(range("U1:V2"));
        sh.rows.entry(2).or_default().hidden = true;
        sh.rows.entry(7).or_default().hidden = true;
        sh.cols.entry(1).or_default().hidden = true;
        sh.cols.entry(2).or_default().size = Some(100.0);
        for (c, style) in [("A1", fixed), ("B1", date), ("N1", tenths), ("A2", unlocked)] {
            sh.set_style(at(c), style);
        }
    }
    if let Some(sh) = wb.sheet_mut(1) {
        sh.protection = Some(Default::default());
        sh.set_style(at("C1"), concealed);
    }
    wb
}

impl Edit for Workbook {
    fn new_book() -> Self {
        two_sheets()
    }
    fn put(&mut self, sheet: usize, at: CellRef, input: &str, array: Option<RangeRef>) {
        let Some(sh) = self.sheet_mut(sheet) else { return };
        // A cell keeps its format when its content is replaced.
        let style = sh.style_id(at);
        if input.is_empty() {
            sh.cells.remove(at);
        } else if input.starts_with('=') {
            sh.cells.set(at, Cell { style, ..Cell::formula(Formula { array, ..Formula::new(input) }) });
        } else {
            sh.cells.set(at, Cell { style, ..Cell::value(input.parse().map_or_else(|_| Value::text(input), Value::Number)) });
        }
    }
}

impl Edit for MapBook {
    fn new_book() -> Self {
        let plan = Plan {
            sheets: vec!["Sheet1", "Data"],
            names: vec![("Rate", None, "0.5"), ("First", None, "$A$1"), ("Top", Some(1), "$A$2")],
            grids: vec![Grid { sheet: 0, name: "Sales", range: range("O1:R5"), columns: SALES.to_vec() }],
            merged: vec![(0, range("U1:V2"))],
            hidden_rows: [(0, 2), (0, 7)].into(),
            // The data rows of the table, whose filter has a criterion.
            filter_rows: vec![(0, 1, 4)],
            widths: [((0, 1), 0.0), ((0, 2), 13.57)].into(),
            protected: [1].into(),
            formats: [((0, at("A1")), "0.00"), ((0, at("B1")), "yyyy/mm/dd"), ((0, at("N1")), "0.0")].into(),
            unlocked: [(0, at("A2"))].into(),
            concealed: [(1, at("C1"))].into(),
            round_as_shown: true,
            file: Some(FILE.into()),
            readings: vec![("東京", "トウキョウ")],
        };
        MapBook { plan, slots: HashMap::new(), spilled: HashMap::new(), areas: HashMap::new() }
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
        // What is asked of the outline. Names: of the workbook (its reference is on the sheet
        // that uses it), of another sheet, and one this sheet does not see.
        ("A17", "=Rate*P2"),
        ("A18", "=First"),
        ("A19", "=Data!Top"),
        ("A20", "=Top"),
        // The table: by name, by column, by its header, and from one of its own rows.
        ("B17", "=SUM(Sales[Price])"),
        ("B18", "=ROWS(Sales)&\"x\"&COLUMNS(sales)"),
        ("B19", "=Sales[[#Headers],[Price]]"),
        ("B20", "=SUM(Sales[[Price]:[Double]])"),
        ("Q2", "=[@Price]*2"),
        ("Q3", "=[@Price]*2"),
        ("Q4", "=[@Price]*2"),
        ("Q5", "=[@Price]*2"),
        // Row 3 is hidden by the table's filter, row 8 by hand.
        ("C17", "=SUBTOTAL(9,P2:P5)"),
        ("C18", "=SUBTOTAL(109,B1:B10)"),
        ("C19", "=SUBTOTAL(9,B1:B10)"),
        ("C20", "=AGGREGATE(9,5,B1:B10)"),
        // Formats, protection, widths, the sheets and the file.
        ("D17", "=CELL(\"format\",A1)"),
        ("D18", "=CELL(\"format\",B1)&CELL(\"format\",C1)"),
        ("D19", "=CELL(\"protect\",A2)&CELL(\"protect\",A3)"),
        ("D20", "=CELL(\"width\",B1)&\"/\"&CELL(\"width\",C1)&\"/\"&CELL(\"width\",D1)"),
        ("E17", "=CELL(\"filename\",Data!A1)"),
        ("E18", "=IFERROR(FORMULATEXT(Data!C1),\"hidden\")&FORMULATEXT(D1)"),
        ("E19", "=SHEETS()&SHEET(\"data\")&SHEET(Data!A1)"),
        ("E20", "=PHONETIC(C21)&PHONETIC(C1)"),
        // Precision as displayed: the format of N1 shows one decimal.
        ("N1", "=10/3"),
        ("N2", "=N1*3"),
        // Arrays that may not spill: from a cell of a table, and over merged cells.
        ("R2", "=SEQUENCE(2)"),
        ("T1", "=SEQUENCE(1,3)"),
    ];
    for (r, item) in ["Item", "a", "b", "c", "d"].into_iter().enumerate() {
        book.put(0, CellRef::new(r as u32, 14), item, None);
        book.put(0, CellRef::new(r as u32, 15), &if r == 0 { "Price".to_string() } else { format!("{}", r * 10) }, None);
    }
    book.put(0, at("Q1"), "Double", None);
    book.put(0, at("R1"), "Note", None);
    book.put(0, at("C21"), "東京", None);
    book.put(1, at("E1"), "=First", None);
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
    // What the outline was asked for.
    let text = |s: &str| Value::text(s);
    assert_eq!(cell(0, 0, "A17"), Value::Number(5.0), "a name of the workbook");
    assert_eq!((cell(0, 0, "A18"), cell(0, 1, "E1")), (Value::Number(1.0), Value::Number(0.0)), "its reference is on the sheet that uses it");
    assert_eq!(cell(1, 0, "A18"), Value::Number(40.0), "a formula with a name follows the cell the name refers to");
    assert_eq!(cell(0, 0, "A19"), Value::Number(100.0), "a name of another sheet, with the sheet");
    assert_eq!(cell(0, 0, "A20"), Value::Error(CellError::Name), "and without it");
    assert_eq!(cell(0, 0, "B17"), Value::Number(100.0), "a column of the table");
    assert_eq!(cell(0, 0, "B18"), text("4x4"), "the table by its name, in either case");
    assert_eq!(cell(0, 0, "B19"), text("Price"));
    assert_eq!(cell(0, 0, "B20"), Value::Number(300.0));
    assert_eq!(cell(0, 0, "Q4"), Value::Number(60.0), "this row of the table the formula is in");
    assert_eq!(cell(0, 0, "C17"), Value::Number(80.0), "SUBTOTAL leaves out the row the filter hides");
    assert_eq!(cell(0, 0, "C18"), Value::Number(44.0), "109 leaves out the row hidden by hand too");
    assert_eq!(cell(0, 0, "C19"), Value::Number(52.0), "9 does not");
    assert_eq!(cell(0, 0, "C20"), Value::Number(44.0));
    assert_eq!(cell(0, 0, "D17"), text("F2"), "CELL(\"format\")");
    assert_eq!(cell(0, 0, "D18"), text("D1G"));
    assert_eq!(cell(0, 0, "D19"), text("01"), "an unlocked cell and a locked one");
    assert_eq!(cell(0, 0, "D20"), text("0/14/8"), "a hidden column, a wide one, one as it comes");
    assert_eq!(cell(0, 0, "E17"), text(&Path::new("/books").join("[budget.xlsx]Data").to_string_lossy()));
    assert_eq!(cell(0, 0, "E18"), text("hidden=SUM(A1:B10)"), "a hidden formula on a protected sheet");
    assert_eq!(cell(0, 0, "E19"), text("222"));
    assert_eq!(cell(0, 0, "E20"), text("トウキョウpear"), "a reading the outline has, and a text without one");
    assert_eq!(cell(0, 0, "N1"), Value::Number(3.3), "precision as displayed");
    assert_eq!(cell(0, 0, "R2"), Value::Error(CellError::Spill), "no array spills from a table");
    assert_eq!(cell(0, 0, "T1"), Value::Error(CellError::Spill), "nor over merged cells");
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
    impl Outline for Bare {
        fn sheet_count(&self) -> usize {
            self.0.sheet_count()
        }
        fn sheet_index(&self, name: &str) -> Option<usize> {
            Outline::sheet_index(&self.0, name)
        }
        fn sheet_name(&self, sheet: usize) -> Option<Cow<'_, str>> {
            self.0.sheet_name(sheet)
        }
        fn date_system(&self) -> DateSystem {
            Outline::date_system(&self.0)
        }
        fn calc_settings(&self) -> CalcSettings {
            self.0.calc_settings()
        }
        fn name(&self, name: &str, sheet: usize) -> Option<Cow<'_, DefinedName>> {
            Outline::name(&self.0, name, sheet)
        }
        fn table(&self, name: &str) -> Option<(usize, Cow<'_, Table>)> {
            Outline::table(&self.0, name)
        }
        fn table_at(&self, sheet: usize, c: CellRef) -> Option<Cow<'_, Table>> {
            self.0.table_at(sheet, c)
        }
        fn merged_in(&self, sheet: usize, range: RangeRef) -> bool {
            self.0.merged_in(sheet, range)
        }
        fn row_hidden(&self, sheet: usize, row: u32) -> bool {
            self.0.row_hidden(sheet, row)
        }
        fn row_filtered(&self, sheet: usize, row: u32) -> bool {
            self.0.row_filtered(sheet, row)
        }
        fn column_width(&self, sheet: usize, col: u32) -> f64 {
            self.0.column_width(sheet, col)
        }
        fn sheet_protected(&self, sheet: usize) -> bool {
            self.0.sheet_protected(sheet)
        }
        fn number_format(&self, sheet: usize, c: CellRef) -> Cow<'_, str> {
            self.0.number_format(sheet, c)
        }
        fn cell_locked(&self, sheet: usize, c: CellRef) -> bool {
            self.0.cell_locked(sheet, c)
        }
        fn formula_hidden(&self, sheet: usize, c: CellRef) -> bool {
            self.0.formula_hidden(sheet, c)
        }
    }
    impl Cells for Bare {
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
    // What is asked of the outline: hidden rows (SUBTOTAL asks per row), names, sheet names.
    let mut wb = Workbook::new();
    let rows = 200_000u32;
    for r in 0..rows {
        put(&mut wb, r, 0, &format!("{}", r % 97));
        if r < 20_000 {
            put(&mut wb, r, 2, &format!("=Rate*A{}", r + 1));
            put(&mut wb, r, 3, &format!("=Sheet1!A{}+1", r + 1));
        }
        if r % 3 == 0 {
            wb.sheet_mut(0).unwrap().rows.entry(r).or_default().hidden = true;
        }
    }
    for r in 0..20 {
        put(&mut wb, r, 1, &format!("=SUBTOTAL(109,A1:A{})", rows - r));
    }
    wb.names.push(gridcraft_model::DefinedName { name: "Rate".into(), scope: None, formula: "0.07".into(), comment: String::new(), hidden: false });
    let mut calc = Calc::new();
    let t = best(5, || {
        let s = Instant::now();
        calc.recalc_all(&mut wb);
        s.elapsed()
    });
    eprintln!("recalc_all, 20 SUBTOTALs of 200k rows, 20k names, 20k sheet references: {t:?}");
}

/// Probe: precision as displayed, which asks for the format of each result.
/// `cargo test -p gridcraft-calc --release -- --ignored --nocapture precision_probe`
#[test]
#[ignore]
#[allow(clippy::disallowed_methods)]
fn precision_probe() {
    let rows = 200_000u32;
    let mut wb = Workbook::new();
    wb.calc.precision_as_displayed = true;
    let fixed = wb.styles.derive(gridcraft_model::StyleId::DEFAULT, |s| s.num_fmt = gridcraft_model::NumFmt::new("0.00"));
    let sh = wb.sheet_mut(0).unwrap();
    for r in 0..rows {
        sh.cells.set(CellRef::new(r, 0), Cell::value(Value::Number(r as f64)));
        sh.cells.set(CellRef::new(r, 1), Cell { style: fixed, ..Cell::formula(Formula::new(&format!("=A{}/3", r + 1))) });
        sh.cells.set(CellRef::new(r, 2), Cell::formula(Formula::new(&format!("=B{}*3", r + 1))));
    }
    let mut calc = Calc::new();
    let t = (0..7)
        .map(|_| {
            let s = std::time::Instant::now();
            calc.recalc_all(&mut wb);
            s.elapsed()
        })
        .min()
        .unwrap_or_default();
    eprintln!("recalc_all, precision as displayed, 400k formulas: {t:?}");
    assert_eq!(wb.sheet(0).map(|s| s.value(CellRef::new(10, 1))), Some(Value::Number(3.33)));
}
