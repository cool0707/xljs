//! The formula engine of a workbook: book.calculate(), cell.calc() and what
//! the print layout works out (conditional formatting, formulas without a
//! saved result, print areas given as formulas).
//!
//! The engine is GridCraft's (the umya-spreadsheet fork's gridcraft/). The
//! workbook itself lives in umya-spreadsheet, and the engine reads its cells
//! there (the `Cells` and `Outline` traits: `Grid`); what it keeps itself is
//! what it can work out again (the parsed formulas, the dependency graph)
//! and what the file has no place for until it is saved: what the formulas
//! give now (`State::pending`) and what arrays spill. The first time
//! something is calculated, the formulas are read; after that only the cells
//! scripts write are read again, and what depends on them is calculated
//! again. Results go into the saved values of the cells with store()
//! (book.calculate(), printing). docs/design/calc-design.md has the reasoning.
//!
//! Formulas are those of dynamic-array Excel: one a script writes spills
//! when it gives several values, and is saved the way Excel saves it
//! (set_formula); the cells an array formula fills belong to it (Areas).

use std::borrow::Cow;
use std::cell::{Cell as StdCell, RefMut};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gridcraft_calc::eval::{Ev, Evaluator, Host};
use gridcraft_calc::{CellView, Cells, FormulaData, Outline};
use gridcraft_core::{Array, CellError, CellRef, DateSystem, RangeRef, Value};
use gridcraft_formula::{Expr, SheetSel};
use gridcraft_model as gm;
use gridcraft_xlsx_formulas::{FunctionInfo, Names, SaveAs, apply_legacy_in, fmla, legacy_reading, save_as};
use umya_spreadsheet::{Cell, CellErrorType, CellFormula, CellFormulaValues, CellRawValue, Workbook, Worksheet};

use super::xlsx::{Book, fmt_num, parse_ref};
use crate::{Error, Result, i18n, t};

/// A cell of the workbook: (sheet index, position).
type Key = (usize, CellRef);

/// What the engine asks about worksheet functions when it reads formulas
/// saved without dynamic-array metadata.
const FUNCTIONS: FunctionInfo = FunctionInfo {
    is_builtin: |name| gridcraft_functions::lookup(name).is_some(),
    is_scalar_arg: |name, i| gridcraft_functions::lookup(name).is_none_or(|s| s.is_scalar_arg(i)),
};

/// Functions the engine has only a stand-in for: it would give an error
/// where the workbook holds the value Excel worked out.
const STAND_INS: &[&str] = &["CUBEKPIMEMBER", "CUBEMEMBER", "CUBEMEMBERPROPERTY", "CUBERANKEDMEMBER", "CUBESET", "CUBESETCOUNT", "CUBEVALUE", "FILTERXML", "WEBSERVICE"];

/// Cells of array formula areas a workbook may have before the areas are no
/// longer followed cell by cell (their formulas then keep their saved values).
const MAX_AREA_CELLS: u64 = 2_000_000;

// ---- what scripts changed ----

/// The cells whose content changed since the engine last calculated (since
/// the workbook was opened, when it has not yet).
#[derive(Default)]
pub(crate) struct Touched {
    /// More changed than is followed cell by cell, or something other than
    /// the content of cells: everything is calculated again.
    all: bool,
    sheets: Vec<String>,
    /// (index in sheets, column, row)
    cells: Vec<(u32, u32, u32)>,
}

const MAX_TOUCHED: usize = 200_000;

impl Touched {
    pub fn cell(&mut self, sheet: &str, col: u32, row: u32) {
        if self.all {
            return;
        }
        if self.cells.len() >= MAX_TOUCHED {
            return self.everything();
        }
        let i = match self.sheets.iter().rposition(|s| s == sheet) {
            Some(i) => i,
            None => {
                self.sheets.push(sheet.to_string());
                self.sheets.len() - 1
            }
        };
        self.cells.push((i as u32, col, row));
    }

    pub fn everything(&mut self) {
        *self = Touched { all: true, ..Default::default() };
    }

    fn any(&self) -> bool {
        self.all || !self.cells.is_empty()
    }
}

// ---- the cells array formulas fill ----

/// The areas the array formulas of a sheet fill beyond their own cell, by
/// first cell: (row, column) -> (last row, last column), 1-based. The cells
/// in them hold what Excel (or store) laid out there and belong to the
/// formula: the file says so with the range of the formula alone, and Excel
/// lays its result over them again.
#[derive(Default)]
pub(crate) struct Areas {
    map: BTreeMap<(u32, u32), (u32, u32)>,
    /// The most rows an area has: how far above a cell its first cell can be.
    tallest: u32,
}

impl Areas {
    fn scan(ws: &Worksheet) -> Areas {
        let mut areas = Areas::default();
        for c in ws.cells() {
            let Some(f) = c.formula_obj().filter(|f| *f.formula_type() == CellFormulaValues::Array) else { continue };
            let at = at_of(c);
            if let Some(r) = RangeRef::parse(f.reference()).filter(|r| r.start == at && !r.is_single() && r.end.is_valid()) {
                areas.tallest = areas.tallest.max(r.end.row - r.start.row + 1);
                areas.map.insert((r.start.row + 1, r.start.col + 1), (r.end.row + 1, r.end.col + 1));
            }
        }
        areas
    }

    /// The area a cell is in: its first and its last cell.
    fn around(&self, col: u32, row: u32) -> Option<((u32, u32), (u32, u32))> {
        if self.map.is_empty() {
            return None;
        }
        let from = row.saturating_sub(self.tallest.saturating_sub(1));
        self.map.range((from, 0)..=(row, col)).find(|((_, c1), (r2, c2))| *c1 <= col && col <= *c2 && row <= *r2).map(|(first, last)| (*first, *last))
    }
}

/// Before a script writes into a cell. When the cell is in the area of an
/// array formula, the area is given up, as in Excel when something is typed
/// over a spilled value: the values the formula filled in go, and the
/// formula keeps its own cell (it gives #SPILL! when it is calculated and
/// the written cell is in its way). Without this the file would still say
/// that the area is the formula's, and Excel would lay the result over what
/// the script wrote. Writing over the formula itself removes its values too.
pub(crate) fn release_area(b: &mut Book, sheet: &str, col: u32, row: u32) {
    let Book { wb, areas, touched, .. } = b;
    let Ok(ws) = wb.sheet_by_name_mut(sheet) else { return };
    if !areas.contains_key(sheet) {
        areas.insert(sheet.to_string(), Areas::scan(ws));
    }
    let Some(areas) = areas.get_mut(sheet) else { return };
    let Some((first, last)) = areas.around(col, row) else { return };
    areas.map.remove(&first);
    let touched = touched.get_mut();
    for r in first.0..=last.0 {
        for c in first.1..=last.1 {
            if (r, c) == first || (r, c) == (row, col) {
                continue;
            }
            if ws.cell((c, r)).is_some_and(|x| !x.is_formula() && !x.raw_value().is_empty()) {
                ws.cell_mut((c, r)).cell_value_mut().set_blank();
                touched.cell(sheet, c, r);
            }
        }
    }
    if first != (row, col) {
        let c = ws.cell_mut((first.1, first.0));
        if let Some(mut f) = c.formula_obj().cloned() {
            f.set_reference(CellRef::new(first.0 - 1, first.1 - 1).a1());
            c.cell_value_mut().set_formula_obj(f);
        }
        touched.cell(sheet, first.1, first.0);
    }
}

// ---- the clock ----

thread_local! {
    /// The time NOW() and TODAY() give instead of the clock's (a test run).
    static FIXED_NOW: StdCell<Option<f64>> = const { StdCell::new(None) };
}

/// Fixes the time the formulas of this thread's scripts see ("2026-04-10T09:00:00",
/// local wall clock time), or frees it again.
pub(crate) fn set_fixed_now(now: Option<&str>) {
    let serial = now.and_then(|s| {
        let s = s.trim();
        let t = ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M"].iter().find_map(|f| chrono::NaiveDateTime::parse_from_str(s, f).ok());
        let t = t.or_else(|| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok().and_then(|d| d.and_hms_opt(0, 0, 0)))?;
        Some(serial_of(t))
    });
    FIXED_NOW.with(|n| n.set(serial));
}

fn serial_of(t: chrono::NaiveDateTime) -> f64 {
    use chrono::{Datelike, Timelike};
    super::xlsx::to_serial(t.year(), t.month(), t.day(), t.hour(), t.minute(), t.second(), t.nanosecond() / 1_000_000, false)
}

/// Now as a serial number of the 1900 date system, in local time (the engine
/// converts it for a 1904 workbook).
fn now_serial() -> f64 {
    FIXED_NOW.with(|n| n.get()).unwrap_or_else(|| serial_of(chrono::Local::now().naive_local()))
}

/// Where RAND() starts: the clock, or always the same in a test run.
fn seed() -> u64 {
    if FIXED_NOW.with(|n| n.get()).is_some() {
        return 0;
    }
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

// ---- values ----

fn error_of(e: &CellErrorType) -> CellError {
    CellError::parse(&e.to_string()).unwrap_or(CellError::Value)
}

/// The error as umya-spreadsheet can save it (it knows the errors of Excel 2007).
fn error_to(e: CellError) -> CellErrorType {
    match e {
        CellError::Null => CellErrorType::Null,
        CellError::Div0 => CellErrorType::Div0,
        CellError::Ref => CellErrorType::Ref,
        CellError::Name => CellErrorType::Name,
        CellError::Num => CellErrorType::Num,
        CellError::NA | CellError::GettingData => CellErrorType::NA,
        _ => CellErrorType::Value,
    }
}

/// The value of a cell for the engine. formula: the cell has one, so an
/// empty text is a result ("") and not a blank cell.
fn value_of(c: &Cell, formula: bool) -> Value {
    match c.raw_value() {
        CellRawValue::Empty => Value::Empty,
        CellRawValue::Numeric(n) => Value::number(*n),
        CellRawValue::Bool(v) => Value::Bool(*v),
        // A picture placed in the cell is #VALUE! to formulas, as in Excel
        // (cell_image finds the formulas that show it).
        CellRawValue::Error(e) => Value::Error(error_of(e)),
        other => {
            let s = other.to_string();
            if s.is_empty() && !formula { Value::Empty } else { Value::text(s) }
        }
    }
}

/// Whether the saved value of a cell is v.
fn same(raw: &CellRawValue, v: &Value) -> bool {
    match (raw, v) {
        (CellRawValue::Empty, Value::Empty) => true,
        (CellRawValue::Numeric(a), Value::Number(b)) => a == b,
        (CellRawValue::Bool(a), Value::Bool(b)) => a == b,
        (CellRawValue::Error(a), Value::Error(b)) => *a == error_to(*b),
        (CellRawValue::String(_) | CellRawValue::Lazy(_), Value::Text(b)) => *super::xlsx::raw_text(raw) == **b,
        (CellRawValue::RichText(a), Value::Text(b)) => *a.text() == **b,
        _ => false,
    }
}

/// Saves v as the result of the formula of c (the formula stays).
fn set_result(c: &mut Cell, v: &Value) {
    match v {
        Value::Empty => c.set_formula_result_blank(),
        Value::Number(n) => c.set_formula_result_number(*n),
        Value::Bool(x) => c.set_formula_result_bool(*x),
        Value::Error(e) => c.set_formula_result_error(error_to(*e)),
        Value::Text(s) => c.set_formula_result_string(s.to_string()),
        Value::Array(_) => return set_result(c, &v.scalar()),
    };
}

/// Saves v as the value of a cell an array formula fills.
fn set_plain(c: &mut Cell, v: &Value) {
    match v {
        Value::Empty => c.cell_value_mut().set_blank(),
        Value::Number(n) => c.cell_value_mut().set_value_number(*n),
        Value::Bool(x) => c.cell_value_mut().set_value_bool(*x),
        Value::Error(e) => c.cell_value_mut().set_formula_result_error(error_to(*e)),
        Value::Text(s) => c.cell_value_mut().set_value_string(s.to_string()),
        Value::Array(_) => return set_plain(c, &v.scalar()),
    };
}

fn at_of(c: &Cell) -> CellRef {
    let co = c.coordinate();
    CellRef::new(co.row_num().saturating_sub(1), co.col_num().saturating_sub(1))
}

fn coord(at: CellRef) -> (u32, u32) {
    (at.col + 1, at.row + 1)
}

// ---- formulas the engine leaves alone ----

/// Why a formula keeps the value it was saved with.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Skip {
    /// The engine cannot read the text (what it says about it).
    Syntax(String),
    /// A function it does not have: an add-in's, a VBA function, ...
    Function(String),
    /// A name the workbook does not define.
    Name(String),
    /// A reference to another workbook.
    External,
    /// A what-if data table.
    DataTable,
    /// An array formula over more cells than are followed.
    Large,
    /// The formula reads its own result, directly or through other formulas.
    Circular,
}

impl Skip {
    /// The reason as scripts get it.
    pub fn reason(&self) -> &'static str {
        match self {
            Skip::Syntax(_) => "syntax",
            Skip::Function(_) => "function",
            Skip::Name(_) => "name",
            Skip::External => "external",
            Skip::DataTable => "dataTable",
            Skip::Large => "large",
            Skip::Circular => "circular",
        }
    }

    /// The function or name it is about.
    pub fn name(&self) -> Option<&str> {
        match self {
            Skip::Function(n) | Skip::Name(n) => Some(n),
            _ => None,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Skip::Syntax(m) => t!("xlsx.calcSkip.syntax", m),
            Skip::Function(n) => t!("xlsx.calcSkip.function", n),
            Skip::Name(n) => t!("xlsx.calcSkip.name", n),
            Skip::External => t!("xlsx.calcSkip.external"),
            Skip::DataTable => t!("xlsx.calcSkip.dataTable"),
            Skip::Large => t!("xlsx.calcSkip.large"),
            Skip::Circular => t!("xlsx.calcSkip.circular"),
        }
    }

    /// What cell.calc() gives for such a formula that has no saved value.
    fn error(&self) -> &'static str {
        match self {
            Skip::External => "#REF!",
            Skip::DataTable | Skip::Large | Skip::Circular => "#VALUE!",
            _ => "#NAME?",
        }
    }
}

/// Why the engine would not work out e as Excel does (None: it does).
fn unsupported(wb: &dyn Outline, sheet: usize, e: &Expr) -> Option<Skip> {
    // The names LET and LAMBDA declare, anywhere in the formula.
    let mut locals: Vec<&str> = Vec::new();
    e.walk(&mut |x| {
        if let Expr::Call(name, args) = x
            && (name == "LET" || name == "LAMBDA")
        {
            let last = args.len().saturating_sub(1);
            for (i, a) in args.iter().enumerate() {
                if let Expr::Name(n) = a
                    && i < last
                    && (name == "LAMBDA" || i % 2 == 0)
                {
                    locals.push(n);
                }
            }
        }
    });
    let local = |n: &str| locals.iter().any(|l| gridcraft_formula::same_name(l, n));
    let external = |s: &str| s.contains('[');
    let check = |x: &Expr| -> Option<Skip> {
        match x {
            Expr::Call(name, _) => {
                let known = gridcraft_calc::is_known_function(name) && !STAND_INS.contains(&name.to_ascii_uppercase().as_str());
                if known || local(name) || wb.name(name, sheet).is_some() { None } else { Some(Skip::Function(name.clone())) }
            }
            Expr::Ref(r) => match &r.sheet {
                SheetSel::Named(s) if external(s) => Some(Skip::External),
                SheetSel::Span(a, z) if external(a) || external(z) => Some(Skip::External),
                _ => None,
            },
            Expr::Name(n) => {
                // "Sheet1!Name" is a name of that sheet.
                let (scope, bare) = match n.rsplit_once('!') {
                    Some((s, _)) if external(s) => return Some(Skip::External),
                    Some((s, bare)) => (wb.sheet_index(&gridcraft_core::unquote_sheet(s)).unwrap_or(sheet), bare),
                    None => (sheet, n.as_str()),
                };
                if local(bare) || wb.name(bare, scope).is_some() || wb.table(bare).is_some() { None } else { Some(Skip::Name(n.clone())) }
            }
            Expr::Struct(st) if !st.table.is_empty() && wb.table(&st.table).is_none() => Some(Skip::Name(st.table.clone())),
            _ => None,
        }
    };
    let mut found: Option<Skip> = None;
    e.walk(&mut |x| {
        if found.is_none() {
            found = check(x);
        }
    });
    found
}

// ---- what the workbook has besides its cells ----

/// What a sheet has besides its cells that formulas read: merged cells,
/// tables, the filter.
#[derive(Default)]
struct LookSheet {
    merges: Vec<RangeRef>,
    tables: Vec<gm::Table>,
    filter: Option<gm::AutoFilter>,
}

impl LookSheet {
    /// Whether a hidden row is one a filter hides (SUBTOTAL leaves those out,
    /// unlike rows hidden by hand).
    fn filters_row(&self, row: u32) -> bool {
        self.filter.as_ref().is_some_and(|f| !f.criteria.is_empty() && row > f.range.start.row && row <= f.range.end.row)
            || self.tables.iter().any(|t| !t.filter.is_empty() && row > t.range.start.row && row <= t.range.end.row)
    }
}

/// The names, tables, merged cells and filters of the workbook as the engine
/// reads them, read from the workbook once: what changes them goes through
/// Book::sheet_mut, which throws the engine (and this) away.
pub(crate) struct Look {
    names: Vec<gm::DefinedName>,
    sheets: Vec<LookSheet>,
    /// The furigana of the texts, for PHONETIC (read when one asks).
    phonetics: std::sync::OnceLock<Vec<gm::PhoneticString>>,
}

impl Look {
    fn read(wb: &Workbook) -> Look {
        let sheets = wb.sheet_collection();
        let mut id = 0;
        let sheets_look = sheets.iter().map(|ws| look_sheet(ws, &mut id)).collect();
        // Names: those of the workbook, and those umya-spreadsheet keeps with
        // the sheet they refer to (of the sheet only when they say so).
        let mut names = Vec::new();
        let mut seen: HashSet<(String, Option<usize>)> = HashSet::new();
        let global = wb.defined_names().iter().map(|d| (None, d));
        let local = sheets.iter().enumerate().flat_map(|(i, ws)| ws.defined_names().iter().map(move |d| (d.has_local_sheet_id().then_some(i), d)));
        for (scope, d) in global.chain(local) {
            let name = d.name();
            if name.is_empty() || name.to_ascii_lowercase().starts_with("_xlnm.") || !seen.insert((name.to_lowercase(), scope)) {
                continue;
            }
            names.push(gm::DefinedName { name: name.to_string(), scope, formula: fmla::from_file(&d.address()), comment: String::new(), hidden: d.hidden() });
        }
        Look { names, sheets: sheets_look, phonetics: Default::default() }
    }

    fn phonetics(&self, wb: &Workbook) -> &[gm::PhoneticString] {
        self.phonetics.get_or_init(|| {
            let mut out = Vec::new();
            for ws in wb.sheet_collection() {
                for c in ws.cell_collection().iter_collection() {
                    let runs = c.cell_value().phonetic_runs();
                    if !runs.is_empty() {
                        let runs = runs.into_iter().map(|(start, end, text)| gm::PhoneticRun { start, end, text }).collect();
                        let kind = c.cell_value().phonetic_type().filter(|k| k != "fullwidthKatakana");
                        let props = Some(gm::PhoneticProps { font_id: 1, kind, alignment: None });
                        out.push(gm::PhoneticString { text: c.value().to_string(), runs, props });
                    }
                }
            }
            out
        })
    }
}

/// What a sheet has besides its cells that formulas depend on.
fn look_sheet(ws: &Worksheet, id: &mut u32) -> LookSheet {
    let mut sh = LookSheet::default();
    let range = |s: &str| RangeRef::parse(&s.replace('$', ""));
    for m in ws.merge_cells() {
        if let Some(r) = range(&m.range()) {
            sh.merges.push(r);
        }
    }
    let hidden: Vec<u32> = ws.row_dimensions().iter().filter(|r| r.hidden() && r.row_num() >= 1).map(|r| r.row_num() - 1).collect();
    // The engine is not told the criteria of a filter: rows hidden inside its
    // range count as filtered out.
    let filtered = |r: &RangeRef| hidden.iter().any(|h| *h > r.start.row && *h <= r.end.row);
    let criterion = || vec![(0u32, gm::FilterCriterion::Values { values: Vec::new(), blanks: false })];
    if let Some(r) = ws.auto_filter().and_then(|f| range(&f.range().range())) {
        sh.filter = Some(gm::AutoFilter { range: r, criteria: if filtered(&r) { criterion() } else { Vec::new() } });
    }
    for t in ws.tables() {
        if !t.is_ok() {
            continue;
        }
        let (a, z) = t.area();
        let r = RangeRef::new(CellRef::new(a.row_num() - 1, a.col_num() - 1), CellRef::new(z.row_num() - 1, z.col_num() - 1));
        *id += 1;
        sh.tables.push(gm::Table {
            id: *id,
            name: (if t.display_name().is_empty() { t.name() } else { t.display_name() }).to_string(),
            range: r,
            header_row: t.header_row_count() > 0,
            totals_row: t.totals_row_shown() || t.totals_row_count() > 0,
            columns: t
                .columns()
                .iter()
                .map(|c| gm::TableColumn { name: c.name().to_string(), totals: Default::default(), totals_label: None, formula: None, unique_name: None, xml: None })
                .collect(),
            style: String::new(),
            banded_rows: false,
            banded_cols: false,
            first_col: false,
            last_col: false,
            filter_button: true,
            filter: if filtered(&r) { criterion() } else { Vec::new() },
            table_type: None,
            connection_id: None,
        });
    }
    sh
}

/// The format of a cell: its own, else its row's, else its column's.
fn style_at(ws: &Worksheet, c: CellRef) -> Option<&umya_spreadsheet::Style> {
    if let Some(cell) = ws.cell_collection().get(coord(c)) {
        return Some(cell.style());
    }
    if let Some(row) = ws.row_dimension(c.row + 1) {
        return Some(row.style());
    }
    ws.column_dimension_by_number(c.col + 1).map(|col| col.style())
}

/// What the engine asks of the workbook besides its cells, answered from the
/// workbook (`self.file`) and what was read of it (`self.look()`).
macro_rules! outline {
    () => {
        fn sheet_count(&self) -> usize {
            self.file.sheet_count()
        }
        fn sheet_index(&self, name: &str) -> Option<usize> {
            self.file.sheet_collection().iter().position(|ws| ws.name().eq_ignore_ascii_case(name))
        }
        fn sheet_name(&self, sheet: usize) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(self.file.sheet_collection().get(sheet)?.name()))
        }
        fn date_system(&self) -> DateSystem {
            self.look_date()
        }
        fn calc_settings(&self) -> gm::CalcSettings {
            // File > Options > Formulas > "Enable iterative calculation":
            // circular references are worked out again and again instead of
            // being an error.
            let options = self.file.calculation_properties();
            let mut calc = gm::CalcSettings { iterative: options.iterate(), ..Default::default() };
            calc.set_max_iterations(options.iterate_count());
            calc.set_max_change(options.iterate_delta());
            calc
        }
        fn name(&self, name: &str, sheet: usize) -> Option<Cow<'_, gm::DefinedName>> {
            let names = &self.look().names;
            names
                .iter()
                .find(|n| n.scope == Some(sheet) && gridcraft_formula::same_name(&n.name, name))
                .or_else(|| names.iter().find(|n| n.scope.is_none() && gridcraft_formula::same_name(&n.name, name)))
                .map(Cow::Borrowed)
        }
        fn table(&self, name: &str) -> Option<(usize, Cow<'_, gm::Table>)> {
            self.look().sheets.iter().enumerate().find_map(|(si, s)| s.tables.iter().find(|t| t.name.eq_ignore_ascii_case(name)).map(|t| (si, Cow::Borrowed(t))))
        }
        fn table_at(&self, sheet: usize, c: CellRef) -> Option<Cow<'_, gm::Table>> {
            self.look().sheets.get(sheet)?.tables.iter().find(|t| t.range.contains(c)).map(Cow::Borrowed)
        }
        fn merged_in(&self, sheet: usize, range: RangeRef) -> bool {
            self.look().sheets.get(sheet).is_some_and(|s| s.merges.iter().any(|m| m.intersects(&range)))
        }
        fn row_hidden(&self, sheet: usize, row: u32) -> bool {
            self.file.sheet_collection().get(sheet).is_some_and(|ws| ws.row_dimension(row + 1).is_some_and(|r| r.hidden()))
        }
        fn row_filtered(&self, sheet: usize, row: u32) -> bool {
            self.row_hidden(sheet, row) && self.look().sheets.get(sheet).is_some_and(|s| s.filters_row(row))
        }
        fn column_width(&self, sheet: usize, col: u32) -> f64 {
            let Some(ws) = self.file.sheet_collection().get(sheet) else { return 8.43 };
            let standard = || {
                let w = ws.sheet_format_properties().default_column_width();
                if w > 0.0 { w } else { 8.43 }
            };
            match ws.column_dimension_by_number(col + 1) {
                Some(c) if c.hidden() => 0.0,
                Some(c) if c.width() > 0.0 => c.width(),
                _ => standard(),
            }
        }
        fn sheet_protected(&self, sheet: usize) -> bool {
            self.file.sheet_collection().get(sheet).is_some_and(|ws| ws.sheet_protection().is_some_and(|p| p.sheet()))
        }
        fn number_format(&self, sheet: usize, c: CellRef) -> Cow<'_, str> {
            let Some(ws) = self.file.sheet_collection().get(sheet) else { return Cow::Borrowed("") };
            Cow::Borrowed(style_at(ws, c).and_then(|s| s.numbering_format()).map_or("General", |f| f.format_code()))
        }
        fn cell_locked(&self, sheet: usize, c: CellRef) -> bool {
            let Some(ws) = self.file.sheet_collection().get(sheet) else { return false };
            style_at(ws, c).and_then(|s| s.protection()).is_none_or(|p| p.locked())
        }
        fn formula_hidden(&self, sheet: usize, c: CellRef) -> bool {
            let Some(ws) = self.file.sheet_collection().get(sheet) else { return false };
            style_at(ws, c).and_then(|s| s.protection()).cloned().is_some_and(|mut p| p.hidden())
        }
        fn phonetic(&self, text: &str) -> Option<Cow<'_, gm::PhoneticString>> {
            self.look().phonetics(self.file).iter().find(|p| p.text == text).map(Cow::Borrowed)
        }
    };
}

/// The workbook without its cells, for the formulas scripts write and read.
#[derive(Clone, Copy)]
struct Outlined<'a> {
    file: &'a Workbook,
    look: &'a Look,
    date: DateSystem,
}

impl<'a> Outlined<'a> {
    fn look(&self) -> &'a Look {
        self.look
    }
    fn look_date(&self) -> DateSystem {
        self.date
    }
}

impl Outline for Outlined<'_> {
    outline!();
}

fn date_system(b: &Book) -> DateSystem {
    if b.date1904 { DateSystem::D1904 } else { DateSystem::D1900 }
}

// ---- the engine ----

/// How a formula cell was saved.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Without dynamic-array metadata: Excel intersects ranges implicitly.
    Legacy,
    /// With it (a formula that spills), over this area when it was saved.
    Dynamic(RangeRef),
    /// Entered with Ctrl+Shift+Enter over this area.
    Array(RangeRef),
}

/// Reads the formula of a cell for the engine: the formula, how it was saved,
/// or why the engine leaves it alone (the cell is then a constant to it, its
/// saved value).
fn make(c: &Cell) -> Result<Option<(gm::Formula, Kind)>, Skip> {
    let Some(f) = c.formula_obj() else { return Ok(None) };
    let text = f.text().trim();
    if *f.formula_type() == CellFormulaValues::DataTable {
        return Err(Skip::DataTable);
    }
    if text.is_empty() {
        // A cell of a shared formula whose first cell is gone.
        return Ok(None);
    }
    let body = text.strip_prefix('=').unwrap_or(text);
    if let Err(e) = gridcraft_formula::parse(body) {
        return Err(Skip::Syntax(e.msg));
    }
    let mut formula = gm::Formula::new(&fmla::from_file(body));
    let at = at_of(c);
    let dynamic = f.dynamic_array();
    let kind = if *f.formula_type() == CellFormulaValues::Array {
        // The formula is in the first cell of the area it fills.
        let area = RangeRef::parse(f.reference()).filter(|r| r.start == at).unwrap_or(RangeRef::cell(at));
        if dynamic {
            Kind::Dynamic(area)
        } else {
            formula.array = Some(area);
            Kind::Array(area)
        }
    } else if dynamic {
        Kind::Dynamic(RangeRef::cell(at))
    } else {
        Kind::Legacy
    };
    formula.dynamic = dynamic;
    Ok(Some((formula, kind)))
}

/// What the engine keeps of a sheet besides the workbook's cells.
#[derive(Default)]
struct SheetState {
    /// The formulas the engine calculates, parsed (the workbook keeps their text).
    formulas: HashMap<CellRef, Arc<gm::Formula>>,
    /// The values arrays spill now, by cell (their first cells have their own).
    spill: BTreeMap<CellRef, Value>,
    /// The range each array spills into now, by its first cell.
    spill_ranges: BTreeMap<CellRef, RangeRef>,
    /// The areas the arrays fill in the workbook's cells (as of when they were
    /// last stored), by first cell. The values there are the arrays', not
    /// cells of their own: the engine reads what spills now instead.
    filled: BTreeMap<CellRef, RangeRef>,
    /// The most rows an area of `filled` has.
    tallest: u32,
}

impl SheetState {
    /// The first cell of the area of `filled` that holds `at` (not as its first cell).
    fn filled_by(&self, at: CellRef) -> Option<CellRef> {
        if self.filled.is_empty() {
            return None;
        }
        let from = CellRef::new(at.row.saturating_sub(self.tallest.saturating_sub(1)), 0);
        self.filled.range(from..=at).find(|(first, r)| **first != at && r.contains(at)).map(|(first, _)| *first)
    }

    fn set_filled(&mut self, filled: BTreeMap<CellRef, RangeRef>) {
        self.tallest = filled.values().map(|r| r.height()).max().unwrap_or(0);
        self.filled = filled;
    }

    fn clear_spill(&mut self, area: RangeRef) {
        if area.count() <= self.spill.len() as u64 {
            for at in area.iter() {
                self.spill.remove(&at);
            }
        } else {
            self.spill.retain(|at, _| !area.contains(*at));
        }
    }
}

/// Whether the file can hold the error as it is.
fn kept_by_file(e: CellError) -> bool {
    matches!(e, CellError::Null | CellError::Div0 | CellError::Value | CellError::Ref | CellError::Name | CellError::Num | CellError::NA)
}

/// The engine's state beside the workbook: the cells themselves are the
/// workbook's (umya-spreadsheet), read through the `Cells` trait.
pub(crate) struct State {
    look: Look,
    date: DateSystem,
    sheets: Vec<SheetState>,
    /// The formula cells that keep the value they were saved with, by
    /// (sheet, row, column), and why.
    skipped: BTreeMap<(usize, u32, u32), Skip>,
    /// What formulas give now where it is not the saved value yet: it is
    /// saved by store() (book.calculate(), printing).
    pending: HashMap<(usize, CellRef), Value>,
    /// The results that are errors the file has no value for (#SPILL!, a
    /// circular reference...): the file has what they are saved as.
    extra: HashMap<(usize, CellRef), CellError>,
    /// Formulas of the same shape share one parsed tree.
    shapes: gm::Shapes,
    /// Formulas without a saved value: calculated the first time, whatever changed.
    fresh: Vec<Key>,
}

impl State {
    fn set_parsed(&mut self, si: usize, at: CellRef, f: gm::Formula) {
        let mut f = Arc::new(f);
        if f.shift.is_none() && f.expr.is_some() {
            self.shapes.share(Arc::make_mut(&mut f), at);
        }
        if let Some(sh) = self.sheets.get_mut(si) {
            sh.formulas.insert(at, f);
        }
    }

    fn formula(&self, si: usize, at: CellRef) -> Option<&Arc<gm::Formula>> {
        self.sheets.get(si)?.formulas.get(&at)
    }

    /// Forgets what the engine had for a cell a script wrote.
    fn forget(&mut self, si: usize, at: CellRef) {
        self.skipped.remove(&(si, at.row, at.col));
        self.pending.remove(&(si, at));
        self.extra.remove(&(si, at));
        if let Some(sh) = self.sheets.get_mut(si) {
            sh.formulas.remove(&at);
        }
    }

    /// Notes what a formula gives now.
    fn note(&mut self, si: usize, at: CellRef, file: Option<&Cell>, v: Value) {
        match &v {
            Value::Error(e) if !kept_by_file(*e) => {
                self.extra.insert((si, at), *e);
            }
            _ if !self.extra.is_empty() => {
                self.extra.remove(&(si, at));
            }
            _ => {}
        }
        if file.is_some_and(|c| same(c.raw_value(), &v)) {
            self.pending.remove(&(si, at));
        } else {
            self.pending.insert((si, at), v);
        }
    }
}

/// The workbook's cells for the engine, with what it keeps beside them.
struct Grid<'a> {
    file: &'a Workbook,
    st: &'a mut State,
}

/// The same to read only.
#[derive(Clone, Copy)]
struct GridRef<'a> {
    file: &'a Workbook,
    st: &'a State,
}

impl<'a> GridRef<'a> {
    fn look(&self) -> &'a Look {
        &self.st.look
    }

    fn look_date(&self) -> DateSystem {
        self.st.date
    }

    fn cells(&self, si: usize) -> Option<&'a umya_spreadsheet::structs::Cells> {
        Some(self.file.sheet_collection().get(si)?.cell_collection())
    }

    /// Calls f with the cell of the workbook as the engine sees it, when it
    /// holds something for the engine.
    fn seen<R>(&self, si: usize, at: CellRef, c: &Cell, f: impl FnOnce(CellView<'_>) -> R) -> Option<R> {
        let formula = c.is_formula();
        let sh = self.st.sheets.get(si)?;
        // A value an array filled in: the engine reads what it spills now.
        if !formula && sh.filled_by(at).is_some() {
            return None;
        }
        let parsed = if formula { sh.formulas.get(&at) } else { None };
        let pending = if self.st.pending.is_empty() { None } else { self.st.pending.get(&(si, at)) };
        let own;
        let value = match pending {
            Some(v) => v,
            None => {
                own = match (!self.st.extra.is_empty()).then(|| self.st.extra.get(&(si, at))).flatten() {
                    Some(e) => Value::Error(*e),
                    None => value_of(c, formula),
                };
                &own
            }
        };
        if parsed.is_none() && value.is_empty() {
            return None;
        }
        Some(f(CellView { value, formula: parsed.map(|f| &**f as &dyn FormulaData), python: false }))
    }

    /// What the cell shows: its own value, or what an array spills into it.
    fn shown(&self, si: usize, at: CellRef) -> Value {
        if let Some(Some(v)) = self.cells(si).and_then(|cells| cells.get(coord(at))).map(|c| self.seen(si, at, c, |v| v.value.clone())) {
            return v;
        }
        self.st.sheets.get(si).and_then(|s| s.spill.get(&at).cloned()).unwrap_or_default()
    }
}

impl Outline for GridRef<'_> {
    outline!();
}

impl Outline for Grid<'_> {
    outline!();
}

impl Grid<'_> {
    fn look(&self) -> &Look {
        &self.st.look
    }

    fn look_date(&self) -> DateSystem {
        self.st.date
    }

    fn view(&self) -> GridRef<'_> {
        GridRef { file: self.file, st: self.st }
    }
}

macro_rules! reads {
    () => {
        fn cell(&self, sheet: usize, c: CellRef, f: &mut dyn FnMut(CellView<'_>)) {
            let g = self.view();
            if let Some(cell) = g.cells(sheet).and_then(|cells| cells.get(coord(c))) {
                g.seen(sheet, c, cell, f);
            }
        }
        fn walk(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
            let g = self.view();
            let Some(cells) = g.cells(sheet) else { return };
            cells.visit_block(range.start.row + 1, range.end.row.saturating_add(1), range.start.col + 1, range.end.col.saturating_add(1), |col, row, cell| {
                let at = CellRef::new(row - 1, col - 1);
                g.seen(sheet, at, cell, |v| f(at, v)).unwrap_or(true)
            });
        }
        fn used_range(&self, sheet: usize) -> Option<RangeRef> {
            let g = self.view();
            let cells = g.cells(sheet)?;
            let mut r = cells.bounds_where(|c| !c.raw_value().is_empty() || c.is_formula()).map(|(c0, r0, c1, r1)| RangeRef::new(CellRef::new(r0 - 1, c0 - 1), CellRef::new(r1 - 1, c1 - 1)));
            for area in g.st.sheets.get(sheet)?.spill_ranges.values() {
                r = Some(r.map_or(*area, |x| x.union(area)));
            }
            r
        }
        fn spilled(&self, sheet: usize, c: CellRef) -> Option<Value> {
            self.view().st.sheets.get(sheet)?.spill.get(&c).cloned()
        }
        fn walk_spilled(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, &Value) -> bool) {
            let g = self.view();
            let Some(sh) = g.st.sheets.get(sheet) else { return };
            if sh.spill.is_empty() {
                return;
            }
            if (range.height() as usize) < sh.spill.len() {
                'rows: for row in range.start.row..=range.end.row {
                    for (c, v) in sh.spill.range(CellRef::new(row, range.start.col)..=CellRef::new(row, range.end.col)) {
                        if !f(*c, v) {
                            break 'rows;
                        }
                    }
                }
            } else {
                for (c, v) in sh.spill.range(range.start..=range.end) {
                    if range.contains(*c) && !f(*c, v) {
                        break;
                    }
                }
            }
        }
        fn spill_area(&self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
            self.view().st.sheets.get(sheet)?.spill_ranges.get(&anchor).copied()
        }
        fn walk_spill_areas(&self, sheet: usize, f: &mut dyn FnMut(CellRef, RangeRef) -> bool) {
            let g = self.view();
            let Some(sh) = g.st.sheets.get(sheet) else { return };
            for (anchor, area) in &sh.spill_ranges {
                if !f(*anchor, *area) {
                    break;
                }
            }
        }
        fn value(&self, sheet: usize, c: CellRef) -> Value {
            self.view().shown(sheet, c)
        }
    };
}

impl<'a> GridRef<'a> {
    fn view(&self) -> GridRef<'a> {
        *self
    }
}

/// (The engine reads through it and writes nothing: a formula worked out on the side.)
impl Cells for GridRef<'_> {
    reads!();

    fn set_value(&mut self, _: usize, _: CellRef, _: Value) -> Option<bool> {
        None
    }
    fn set_formula(&mut self, _: usize, _: CellRef, _: gm::Formula) -> bool {
        false
    }
    fn set_spill(&mut self, _: usize, _: CellRef, _: RangeRef, _: &Array) {}
    fn remove_spill(&mut self, _: usize, _: CellRef) -> Option<RangeRef> {
        None
    }
    fn clear_spills(&mut self, _: usize) {}
}

impl Cells for Grid<'_> {
    reads!();

    fn set_value(&mut self, sheet: usize, c: CellRef, value: Value) -> Option<bool> {
        let cell = self.file.sheet_collection().get(sheet)?.cell_collection().get(coord(c))?;
        let value = match value {
            Value::Array(_) => value.scalar(),
            v => v,
        };
        let changed = self.view().seen(sheet, c, cell, |v| *v.value != value)?;
        if changed {
            self.st.note(sheet, c, Some(cell), value);
        }
        Some(changed)
    }

    fn set_formula(&mut self, sheet: usize, c: CellRef, formula: gm::Formula) -> bool {
        if self.st.formula(sheet, c).is_none() {
            return false;
        }
        self.st.set_parsed(sheet, c, formula);
        true
    }

    fn set_spill(&mut self, sheet: usize, anchor: CellRef, area: RangeRef, values: &Array) {
        let Some(sh) = self.st.sheets.get_mut(sheet) else { return };
        for (index, cell) in area.iter().enumerate() {
            if cell != anchor {
                sh.spill.insert(cell, values.data.get(index).cloned().unwrap_or_default());
            }
        }
        sh.spill_ranges.insert(anchor, area);
    }

    fn remove_spill(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        let sh = self.st.sheets.get_mut(sheet)?;
        let area = sh.spill_ranges.remove(&anchor)?;
        sh.clear_spill(area);
        Some(area)
    }

    fn clear_spills(&mut self, sheet: usize) {
        if let Some(sh) = self.st.sheets.get_mut(sheet) {
            sh.spill.clear();
            sh.spill_ranges.clear();
        }
    }
}

/// The formula engine of a workbook: the calculation (parsed formulas, the
/// dependency graph) and what it keeps beside the workbook's cells.
pub(crate) struct Engine {
    calc: gridcraft_calc::Calc,
    st: State,
}

impl Engine {
    fn build(b: &Book) -> Engine {
        let sheets = b.wb.sheet_collection();
        let mut st = State {
            look: Look::read(&b.wb),
            date: date_system(b),
            sheets: sheets.iter().map(|_| SheetState::default()).collect(),
            skipped: BTreeMap::new(),
            pending: HashMap::new(),
            extra: HashMap::new(),
            shapes: gm::Shapes::default(),
            fresh: Vec::new(),
        };
        let mut calc = gridcraft_calc::Calc::new();
        calc.seed(seed());
        let mut formulas: Vec<(Key, Kind)> = Vec::new();
        let mut budget = MAX_AREA_CELLS;
        for (si, ws) in sheets.iter().enumerate() {
            for c in ws.cell_collection().iter_collection() {
                if !c.is_formula() {
                    continue;
                }
                let at = at_of(c);
                match make(c) {
                    Err(skip) => {
                        st.skipped.insert((si, at.row, at.col), skip);
                    }
                    Ok(None) => {}
                    Ok(Some((f, kind))) => {
                        // Array formulas over more cells than are followed keep their values.
                        if let Kind::Array(r) | Kind::Dynamic(r) = kind
                            && !r.is_single()
                        {
                            if r.count() > budget {
                                st.skipped.insert((si, at.row, at.col), Skip::Large);
                                continue;
                            }
                            budget -= r.count();
                        }
                        st.set_parsed(si, at, f);
                        formulas.push(((si, at), kind));
                    }
                }
            }
        }
        // With every name and table in place: the formulas the engine would
        // not work out as Excel does keep their saved values.
        let mut legacy: Vec<Vec<CellRef>> = vec![Vec::new(); sheets.len()];
        let mut filled: Vec<BTreeMap<CellRef, RangeRef>> = vec![BTreeMap::new(); sheets.len()];
        for ((si, at), kind) in formulas {
            if settle(&b.wb, &mut st, si, at) {
                continue;
            }
            match kind {
                Kind::Legacy => legacy[si].push(at),
                Kind::Array(r) | Kind::Dynamic(r) if !r.is_single() => {
                    filled[si].insert(at, r);
                }
                _ => {}
            }
            if sheets[si].cell(coord(at)).is_some_and(|c| c.raw_value().is_empty()) {
                st.fresh.push((si, at));
            }
        }
        // The values the arrays filled in are what they spill until they are
        // calculated again.
        for (si, areas) in filled.into_iter().enumerate() {
            let cells = sheets[si].cell_collection();
            let sh = &mut st.sheets[si];
            for (first, r) in &areas {
                for at in r.iter().filter(|p| p != first) {
                    if let Some(c) = cells.get(coord(at)).filter(|c| !c.is_formula()) {
                        let v = value_of(c, false);
                        if !v.is_empty() {
                            sh.spill.insert(at, v);
                        }
                    }
                }
            }
            sh.spill_ranges = areas.clone();
            sh.set_filled(areas);
        }
        let mut e = Engine { calc, st };
        let mut grid = Grid { file: &b.wb, st: &mut e.st };
        apply_legacy_in(&mut grid, legacy.into_iter().enumerate().filter(|(_, v)| !v.is_empty()).collect(), FUNCTIONS);
        e.calc.rebuild_in(&GridRef { file: &b.wb, st: &e.st });
        e
    }

    /// Takes over the cells scripts wrote. None: the engine no longer matches
    /// the workbook and has to be made again.
    fn take_in(&mut self, b: &Book, touched: &Touched) -> Option<Vec<Key>> {
        let index = |n: &str| b.wb.sheet_collection().iter().position(|ws| ws.name() == n);
        let sheets: Vec<usize> = touched.sheets.iter().map(|n| index(n)).collect::<Option<_>>()?;
        if b.wb.sheet_count() != self.st.sheets.len() {
            return None;
        }
        let mut cells = touched.cells.clone();
        cells.sort_unstable();
        cells.dedup();
        let mut keys = Vec::with_capacity(cells.len());
        let mut legacy: BTreeMap<usize, Vec<CellRef>> = BTreeMap::new();
        for (i, col, row) in cells {
            let si = *sheets.get(i as usize)?;
            let ws = b.wb.sheet_collection().get(si)?;
            let at = CellRef::new(row.checked_sub(1)?, col.checked_sub(1)?);
            self.st.forget(si, at);
            // An area the script wrote into is given up (release_area): its
            // cells are cells of their own again.
            let sh = &mut self.st.sheets[si];
            let first = if sh.filled.contains_key(&at) { Some(at) } else { sh.filled_by(at) };
            if let Some(first) = first {
                let kept = ws.cell(coord(first)).and_then(|c| c.formula_obj()).and_then(|f| RangeRef::parse(f.reference())) == sh.filled.get(&first).copied();
                if !kept {
                    let mut filled = std::mem::take(&mut sh.filled);
                    filled.remove(&first);
                    sh.set_filled(filled);
                }
            }
            if let Some(c) = ws.cell((col, row)) {
                match make(c) {
                    Err(skip) => {
                        self.st.skipped.insert((si, at.row, at.col), skip);
                    }
                    Ok(None) => {}
                    Ok(Some((f, kind))) => {
                        self.st.set_parsed(si, at, f);
                        if !settle(&b.wb, &mut self.st, si, at) && kind == Kind::Legacy {
                            legacy.entry(si).or_default().push(at);
                        }
                    }
                }
            }
            keys.push((si, at));
        }
        apply_legacy_in(&mut Grid { file: &b.wb, st: &mut self.st }, legacy.into_iter().collect(), FUNCTIONS);
        Some(keys)
    }

    fn view<'a>(&'a self, b: &'a Book) -> GridRef<'a> {
        GridRef { file: &b.wb, st: &self.st }
    }

    /// Works out a formula as if it were in the cell at, without storing it.
    fn eval(&self, b: &Book, si: usize, at: CellRef, e: &Expr) -> Ev {
        let mut host = Reader { g: self.view(b), now: now_serial(), rng: seed() | 1 };
        Evaluator::new(&mut host, si, at).eval(e)
    }

    fn eval_value(&self, b: &Book, si: usize, at: CellRef, e: &Expr) -> Value {
        let mut host = Reader { g: self.view(b), now: now_serial(), rng: seed() | 1 };
        Evaluator::new(&mut host, si, at).value(e)
    }
}

/// Checks the formula of a cell against the workbook's names and tables.
/// One the engine would not work out as Excel does is left alone (the saved
/// value stays): true then.
fn settle(file: &Workbook, st: &mut State, si: usize, at: CellRef) -> bool {
    let Some(expr) = st.formula(si, at).and_then(|f| f.expr_arc()) else { return true };
    let outline = Outlined { file, look: &st.look, date: st.date };
    let Some(skip) = unsupported(&outline, si, &expr) else { return false };
    st.skipped.insert((si, at.row, at.col), skip);
    if let Some(sh) = st.sheets.get_mut(si) {
        sh.formulas.remove(&at);
    }
    true
}

/// Reads the workbook for a formula worked out on the side (its cells are up
/// to date: nothing is calculated on the way).
struct Reader<'a> {
    g: GridRef<'a>,
    now: f64,
    rng: u64,
}

impl Host for Reader<'_> {
    fn book(&self) -> &dyn gridcraft_calc::Cells {
        &self.g
    }
    fn cell_value(&mut self, sheet: usize, c: CellRef) -> Value {
        self.g.shown(sheet, c)
    }
    fn now_serial(&self) -> f64 {
        self.now
    }
    fn random(&mut self) -> f64 {
        // xorshift64*, as the engine's own.
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Brings the engine up to date with the workbook and gives it: it is made
/// when there is none, the cells written since are taken over, and what
/// depends on them is calculated again (all: every formula).
fn engine(b: &Book, all: bool) -> RefMut<'_, Engine> {
    let mut slot = b.calc.borrow_mut();
    let mut touched = b.touched.borrow_mut();
    let mut all = all || touched.all;
    if touched.all {
        *slot = None;
    }
    let mut keys = Vec::new();
    if let Some(e) = slot.as_mut() {
        match e.take_in(b, &touched) {
            Some(k) => keys = k,
            // The engine does not match the workbook any more.
            None => (*slot, all) = (None, true),
        }
    }
    let made = slot.is_none();
    if made {
        let mut e = Engine::build(b);
        keys = std::mem::take(&mut e.st.fresh);
        match e.take_in(b, &touched) {
            Some(k) => keys.extend(k),
            None => all = true,
        }
        *slot = Some(Box::new(e));
    }
    let any = made || touched.any();
    *touched = Touched::default();
    drop(touched);
    let mut e = RefMut::map(slot, |s| &mut **s.as_mut().expect("the engine was just made"));
    e.calc.fixed_now = Some(now_serial());
    // LENB and the like count bytes as the Excel of the language does.
    gridcraft_functions::set_dbcs(i18n::current().excel.dbcs);
    let Engine { calc, st } = &mut *e;
    let mut grid = Grid { file: &b.wb, st };
    if all {
        calc.recalc_all_in(&mut grid);
    } else if any {
        // Also calculates the formulas that change on their own (NOW, RAND, OFFSET).
        calc.cells_changed_in(&mut grid, &keys);
    }
    e
}

/// What the engine gives a formula on a circular reference, and those that
/// read one (Excel shows 0 and warns; the engine does not iterate).
fn circular(v: &Value) -> bool {
    *v == Value::Error(CellError::Circ)
}

/// Whether a sheet has a formula.
fn has_formulas(b: &Book) -> bool {
    b.wb.sheet_collection().iter().any(|ws| ws.cell_collection().iter_collection().any(|c| c.is_formula()))
}

/// Saves what the engine worked out as the values of the workbook's cells:
/// the results of the formulas and the cells array formulas fill. Returns how
/// many cells changed.
fn store(b: &mut Book) -> usize {
    let Book { wb, calc, areas: written, .. } = b;
    let Some(e) = calc.get_mut().as_deref_mut() else { return 0 };
    let st = &mut e.st;
    let mut changed = 0;
    for ((si, at), v) in std::mem::take(&mut st.pending) {
        // A circular reference has no result: the saved value stays.
        if circular(&v) {
            continue;
        }
        let Ok(ws) = wb.sheet_mut(si) else { continue };
        let c = ws.cell_mut(coord(at));
        if c.is_formula() && !same(c.raw_value(), &v) {
            set_result(c, &v);
            // The picture Excel saved as the result (`vm`) is not the result any more.
            c.set_value_meta_index(0);
            changed += 1;
        }
    }
    for (si, sh) in st.sheets.iter_mut().enumerate() {
        let Ok(ws) = wb.sheet_mut(si) else { continue };
        for (at, v) in &sh.spill {
            if circular(v) {
                continue;
            }
            let c = ws.cell_mut(coord(*at));
            if !c.is_formula() && !same(c.raw_value(), v) {
                set_plain(c, v);
                changed += 1;
            }
        }
        if sh.filled == sh.spill_ranges {
            continue;
        }
        // What an array no longer fills is emptied, and the formula's own
        // note of its area follows.
        for (first, old) in &sh.filled {
            let new = sh.spill_ranges.get(first).copied().unwrap_or(RangeRef::cell(*first));
            for at in old.iter().filter(|p| !new.contains(*p) && !sh.spill.contains_key(p)) {
                if let Some(c) = ws.cell(coord(at))
                    && !c.is_formula()
                    && !c.raw_value().is_empty()
                {
                    ws.cell_mut(coord(at)).cell_value_mut().set_blank();
                    changed += 1;
                }
            }
        }
        let firsts: HashSet<CellRef> = sh.filled.keys().chain(sh.spill_ranges.keys()).copied().collect();
        for first in firsts {
            let new = sh.spill_ranges.get(&first).copied().unwrap_or(RangeRef::cell(first));
            if sh.filled.get(&first) == Some(&new) {
                continue;
            }
            let c = ws.cell_mut(coord(first));
            if let Some(mut f) = c.formula_obj().filter(|f| *f.formula_type() == CellFormulaValues::Array).cloned() {
                f.set_reference(new.a1());
                c.cell_value_mut().set_formula_obj(f);
            }
        }
        // The ranges of the formulas changed: read again before the next write.
        written.remove(ws.name());
        sh.set_filled(sh.spill_ranges.clone());
    }
    changed
}

// ---- book.calculate() ----

/// A formula that kept its saved value.
pub(crate) struct Skipped {
    pub sheet: String,
    pub address: String,
    pub formula: String,
    pub skip: Skip,
}

pub(crate) struct Summary {
    /// Formulas the engine worked out.
    pub formulas: usize,
    /// Cells whose saved value changed.
    pub changed: usize,
    pub skipped: Vec<Skipped>,
}

/// Calculates every formula of the workbook and saves the results in its cells.
pub(crate) fn calculate(b: &mut Book) -> Summary {
    let (formulas, skipped) = {
        let e = engine(b, true);
        let g = e.view(b);
        let mut skipped: BTreeMap<(usize, u32, u32), Skip> = e.st.skipped.clone();
        let mut formulas = 0;
        for (si, sh) in e.st.sheets.iter().enumerate() {
            for at in sh.formulas.keys() {
                if circular(&g.shown(si, *at)) {
                    skipped.insert((si, at.row, at.col), Skip::Circular);
                } else {
                    formulas += 1;
                }
            }
        }
        (formulas, skipped)
    };
    let changed = store(b);
    let skipped = skipped
        .into_iter()
        .filter_map(|((si, row, col), skip)| {
            let ws = b.wb.sheet(si).ok()?;
            let formula = ws.cell((col + 1, row + 1)).map(|c| c.formula().to_string()).unwrap_or_default();
            Some(Skipped { sheet: ws.name().to_string(), address: CellRef::new(row, col).a1(), formula: format!("={}", formula.trim_start_matches('=')), skip })
        })
        .collect();
    Summary { formulas, changed, skipped }
}

/// Before the workbook is printed: the formulas that depend on what scripts
/// wrote (and those without a saved value, and NOW and the like) are
/// calculated and their results saved, so that the pages show them.
pub(crate) fn refresh(b: &mut Book) {
    if b.calc.borrow().is_none() && !has_formulas(b) {
        return;
    }
    drop(engine(b, false));
    store(b);
}

// ---- cell.calc() and the values the print layout asks for ----

/// A value worked out for conditional formatting (xlsx_cond.rs).
#[derive(Clone, Debug, PartialEq)]
pub enum CalcVal {
    Num(f64),
    Str(String),
    Bool(bool),
    Empty,
    Err,
}

impl From<Value> for CalcVal {
    fn from(v: Value) -> CalcVal {
        match v.scalar() {
            Value::Number(n) => CalcVal::Num(n),
            Value::Text(s) => CalcVal::Str(s.to_string()),
            Value::Bool(b) => CalcVal::Bool(b),
            Value::Empty => CalcVal::Empty,
            _ => CalcVal::Err,
        }
    }
}

/// A formula read once, to be worked out for many cells (eval_at).
pub struct Prepared(Expr);

pub fn prepare(formula: &str) -> Option<Prepared> {
    let body = formula.trim();
    let body = fmla::from_file(body.strip_prefix('=').unwrap_or(body));
    gridcraft_formula::parse(&body).ok().map(Prepared)
}

/// The value of a prepared formula for the cell at (column, row): it was
/// written for the cell dc columns to the left and dr rows above, and its
/// relative references move with it.
pub fn eval_at(b: &Book, sheet: &str, f: &Prepared, at: (u32, u32), dc: i64, dr: i64) -> CalcVal {
    let Some(si) = sheet_index(b, sheet) else { return CalcVal::Err };
    let e = engine(b, false);
    let pos = CellRef::new(at.1.saturating_sub(1), at.0.saturating_sub(1));
    if dc == 0 && dr == 0 {
        return e.eval_value(b, si, pos, &f.0).into();
    }
    e.eval_value(b, si, pos, &gridcraft_formula::adjust::shift_relative(f.0.clone(), dr, dc)).into()
}

/// The value of a cell (a formula without a saved result is worked out).
pub fn value_at(b: &Book, sheet: &str, col: u32, row: u32) -> CalcVal {
    let Some(c) = b.sheet(sheet).ok().and_then(|ws| ws.cell((col, row))) else { return CalcVal::Empty };
    if c.is_formula() && c.raw_value().is_empty() {
        let Some(si) = sheet_index(b, sheet) else { return CalcVal::Empty };
        return engine(b, false).view(b).shown(si, CellRef::new(row.saturating_sub(1), col.saturating_sub(1))).into();
    }
    value_of(c, c.is_formula()).into()
}

/// The value of the formula in the cell, as text: worked out now, from the
/// cells as they are.
pub fn calc_cell(b: &Book, sheet: &str, r: &str) -> Result<String> {
    let (col, row) = parse_ref(r)?;
    let ws = b.sheet(sheet)?;
    let Some(c) = ws.cell((col, row)) else { return Ok(String::new()) };
    if !c.is_formula() {
        return Ok(text_of(&value_of(c, false)));
    }
    let Some(si) = sheet_index(b, sheet) else { return Ok(String::new()) };
    let e = engine(b, false);
    let g = e.view(b);
    let at = CellRef::new(row - 1, col - 1);
    let now = g.shown(si, at);
    if let Some(skip) = e.st.skipped.get(&(si, at.row, at.col)) {
        return match skip {
            Skip::Syntax(m) => Err(Error::msg(format!("formula: {m}"))),
            _ if c.raw_value().is_empty() => Ok(skip.error().to_string()),
            _ => Ok(text_of(&now)),
        };
    }
    let v = match e.st.formula(si, at) {
        // A formula on a circular reference has no result.
        _ if circular(&now) => now,
        // An array formula's own cell shows the first of its values.
        Some(f) if f.array.is_none() => match f.expr_arc() {
            Some(expr) => match e.eval_value(b, si, at, &expr) {
                // Several values with something in their way: the formula cannot spill.
                Value::Array(_) if now == Value::Error(CellError::Spill) => now,
                v => v,
            },
            None => now,
        },
        _ => now,
    };
    if circular(&v.scalar()) {
        // Like the other formulas that are not calculated: the saved value.
        return Ok(if c.raw_value().is_empty() { Skip::Circular.error().to_string() } else { text_of(&value_of(c, true)) });
    }
    Ok(text_of(&v))
}

/// A value as cell.calc() gives it: like Excel shows it in the General format.
fn text_of(v: &Value) -> String {
    match v.scalar() {
        Value::Number(n) => fmt_calc(n),
        Value::Error(e) => e.as_str().to_string(),
        v => v.to_text().unwrap_or_default(),
    }
}

/// The picture a cell shows: one placed in it, or what its formula gives
/// (`=B2`, `=Sheet1!B2`, `=IF(...,B2)`, `=XLOOKUP(...)`), also for a formula
/// written by a script that has no saved result. None when it shows none.
pub fn cell_image(b: &Book, sheet: &str, col: u32, row: u32) -> Option<usize> {
    if b.cell_images.images.is_empty() {
        return None;
    }
    let c = b.sheet(sheet).ok()?.cell((col, row))?;
    match c.raw_value() {
        CellRawValue::Error(_) => {
            if let Some(i) = b.cell_images.of(c) {
                return Some(i);
            }
        }
        CellRawValue::Empty => {}
        _ => return None,
    }
    if !c.is_formula() {
        return None;
    }
    let si = sheet_index(b, sheet)?;
    let e = engine(b, false);
    Pictures { g: e.view(b), b, number: false, seen: HashMap::new() }.shown((si, CellRef::new(row - 1, col - 1)), 0)
}

/// Finds the picture a formula hands on. To the engine a picture is #VALUE!,
/// like any formula that works with one (`=B2&""`, `=B2+1`); a formula that
/// only passes it on (`=B2`, IF, the lookups) is told apart by working it
/// out twice with the pictures standing in as values: once as a text and
/// once as a number that nothing else gives. Only a formula that leaves both
/// as they are shows the picture.
struct Pictures<'a> {
    g: GridRef<'a>,
    b: &'a Book,
    /// The pictures stand in as numbers (else as texts).
    number: bool,
    /// The formulas worked out so far.
    seen: HashMap<(Key, bool), Value>,
}

/// Formulas that hand a picture on from one to the next.
const MAX_PICTURE_DEPTH: usize = 32;

impl Pictures<'_> {
    const TEXT: &'static str = "\u{E000}xljs-picture:";
    const NUMBER: f64 = 8.25e200;

    fn stand_in(&self, i: usize) -> Value {
        if self.number { Value::Number(Self::NUMBER + i as f64 * 1e186) } else { Value::text(format!("{}{i}", Self::TEXT)) }
    }

    fn picture(&self, v: &Value) -> Option<usize> {
        let n = self.b.cell_images.images.len();
        match v {
            Value::Text(t) if !self.number => t.strip_prefix(Self::TEXT)?.parse().ok().filter(|i| *i < n),
            Value::Number(x) if self.number => (0..n).find(|i| *x == Self::NUMBER + *i as f64 * 1e186),
            _ => None,
        }
    }

    /// The picture the formula cell shows, when both ways agree.
    fn shown(&mut self, k: Key, depth: usize) -> Option<usize> {
        self.number = false;
        let text = self.formula(k, depth);
        let as_text = self.picture(&text)?;
        self.number = true;
        let number = self.formula(k, depth);
        let as_number = self.picture(&number);
        self.number = false;
        as_number.filter(|i| *i == as_text)
    }

    /// The value of a formula cell with the pictures standing in.
    fn formula(&mut self, k: Key, depth: usize) -> Value {
        if let Some(v) = self.seen.get(&(k, self.number)) {
            return v.clone();
        }
        let error = Value::Error(CellError::Value);
        let Some(expr) = self.g.st.formula(k.0, k.1).and_then(|f| f.expr_arc()) else { return error };
        // Until it is worked out: a formula that reads itself shows none.
        self.seen.insert((k, self.number), error.clone());
        let mut host = PictureHost { p: self, depth };
        let v = Evaluator::new(&mut host, k.0, k.1).value(&expr).scalar();
        self.seen.insert((k, self.number), v.clone());
        v
    }

    /// A cell as a formula reads it.
    fn cell(&mut self, sheet: usize, c: CellRef, depth: usize) -> Value {
        let v = self.g.shown(sheet, c);
        // Only a cell that is #VALUE! can be a picture.
        if v != Value::Error(CellError::Value) {
            return v;
        }
        if let Some(i) = self.b.wb.sheet_collection().get(sheet).and_then(|ws| ws.cell((c.col + 1, c.row + 1))).and_then(|x| self.b.cell_images.of(x)) {
            return self.stand_in(i);
        }
        if depth >= MAX_PICTURE_DEPTH || self.g.st.formula(sheet, c).is_none() {
            return v;
        }
        let got = self.formula((sheet, c), depth + 1);
        if self.picture(&got).is_some() { got } else { v }
    }
}

struct PictureHost<'p, 'a> {
    p: &'p mut Pictures<'a>,
    depth: usize,
}

impl Host for PictureHost<'_, '_> {
    fn book(&self) -> &dyn gridcraft_calc::Cells {
        &self.p.g
    }
    fn cell_value(&mut self, sheet: usize, c: CellRef) -> Value {
        self.p.cell(sheet, c, self.depth)
    }
    fn now_serial(&self) -> f64 {
        now_serial()
    }
    fn random(&mut self) -> f64 {
        0.5
    }
}

/// The cells a reference formula points at, such as a dynamic print area
/// `OFFSET(Sheet1!$A$1,0,0,MAX(...),7)` or a plain `Sheet1!$A$1:$G$40`
/// (1-based: c1, r1, c2, r2). None when it is something else or out of the sheet.
pub fn eval_area(b: &Book, sheet: &str, formula: &str) -> Option<(u32, u32, u32, u32)> {
    let f = prepare(formula)?;
    let si = sheet_index(b, sheet)?;
    let e = engine(b, false);
    let Ev::R(areas) = e.eval(b, si, CellRef::new(0, 0), &f.0) else { return None };
    let [a] = areas.as_slice() else { return None };
    let r = a.range;
    if r.is_full_rows() || r.is_full_cols() || !r.end.is_valid() {
        return None;
    }
    Some((r.start.col + 1, r.start.row + 1, r.end.col + 1, r.end.row + 1))
}

// ---- formulas as scripts write and read them ----

/// What the formulas scripts write and read are checked against: the
/// workbook's sheets, names and tables, without its cells.
pub(crate) struct Shape {
    look: Look,
    names: Names,
}

fn shape(b: &Book) -> RefMut<'_, Shape> {
    let mut slot = b.shape.borrow_mut();
    if slot.is_none() {
        *slot = Some(Box::new(Shape { look: Look::read(&b.wb), names: Names::default() }));
    }
    RefMut::map(slot, |s| &mut **s.as_mut().expect("the shape was just made"))
}

/// The index of the sheet `name`.
fn sheet_index(b: &Book, name: &str) -> Option<usize> {
    b.wb.sheet_collection().iter().position(|ws| ws.name() == name)
}

/// Writes a formula into a cell as Excel takes one that is typed in: a
/// formula that gives several values (`FILTER(...)`, `A1:A3*2`) is a dynamic
/// array formula and spills, and an `@` asks for one value of several. The
/// file holds it as Excel saves it: an array formula with dynamic-array
/// metadata when evaluating it the old way (implicit intersection) would
/// give something else, a plain formula otherwise. An empty text removes the
/// formula and the value.
pub(crate) fn set_formula(b: &mut Book, sheet: &str, col: u32, row: u32, text: &str) -> Result<()> {
    let body = text.trim();
    let body = body.strip_prefix('=').unwrap_or(body);
    let saved = (!body.trim().is_empty()).then(|| file_form(b, sheet, col, row, body));
    let c = b.cell_mut(sheet, col, row)?;
    // The value the cell had is not the formula's.
    c.cell_value_mut().set_blank();
    let Some((text, dynamic)) = saved else { return Ok(()) };
    if dynamic {
        // Its range is its own cell until it is calculated (store), here or
        // by Excel when it opens the file.
        let mut f = CellFormula::default();
        f.set_text(text);
        f.set_formula_type(CellFormulaValues::Array);
        f.set_dynamic_array(true);
        c.cell_value_mut().set_formula_obj(f);
    } else {
        c.set_formula(text);
    }
    // Excel works the results out when it opens the file.
    b.wb.calculation_properties_mut().set_full_calc_on_load(true);
    Ok(())
}

/// A formula a script wrote as the file holds it, and whether it is a
/// dynamic array formula there.
fn file_form(b: &Book, sheet: &str, col: u32, row: u32, body: &str) -> (String, bool) {
    // A prefix the script wrote itself (`_xlfn.`) says nothing about the formula.
    let Ok(expr) = gridcraft_formula::parse(&formula_from_file(body)) else { return (formula_to_file(body), false) };
    let Some(si) = sheet_index(b, sheet) else { return (formula_to_file(body), false) };
    let mut shape = shape(b);
    let Shape { look, names } = &mut *shape;
    let wb = Outlined { file: &b.wb, look, date: date_system(b) };
    let at = CellRef::new(row.saturating_sub(1), col.saturating_sub(1));
    match save_as(&wb, si, at, &gm::Formula::from_expr(expr), FUNCTIONS, names) {
        SaveAs::Unchanged => (formula_to_file(body), false),
        // Every `@` is one Excel implies in a formula without the metadata.
        SaveAs::Legacy(e) => (fmla::to_file(&gm::Formula::from_expr(e)), false),
        SaveAs::Dynamic => (formula_to_file(body), true),
    }
}

/// The formula of a cell as Excel shows it, and as a script would write it
/// to get the same (no `=`): without the prefixes of the file, and with `@`
/// where a formula saved without dynamic-array metadata takes one value of
/// several (`@A1:A5`, `@Names`). None when the cell has no formula.
pub(crate) fn formula_shown(b: &Book, sheet: &str, col: u32, row: u32) -> Option<String> {
    let c = b.sheet(sheet).ok()?.cell((col, row))?;
    let f = c.formula_obj()?;
    if f.text().trim().is_empty() {
        return None;
    }
    let shown = formula_from_file(f.text());
    // Array formulas work with every value as they are written.
    if f.dynamic_array() || *f.formula_type() != CellFormulaValues::Normal && *f.formula_type() != CellFormulaValues::Shared {
        return Some(shown);
    }
    let formula = gm::Formula::new(&shown);
    if formula.expr.is_none() {
        return Some(shown);
    }
    let Some(si) = sheet_index(b, sheet) else { return Some(shown) };
    let mut shape = shape(b);
    let Shape { look, names } = &mut *shape;
    let wb = Outlined { file: &b.wb, look, date: date_system(b) };
    let at = CellRef::new(row.saturating_sub(1), col.saturating_sub(1));
    let shown = legacy_reading(&wb, si, at, &formula, FUNCTIONS, names).map_or(shown, |read| read.text);
    Some(this_row_shown(&shown, own_table(b, sheet, col, row).as_deref()))
}

/// The table whose data rows hold the cell.
fn own_table(b: &Book, sheet: &str, col: u32, row: u32) -> Option<String> {
    let ws = b.sheet(sheet).ok()?;
    ws.tables().iter().find_map(|t| {
        let (a, z) = t.area();
        let inside = (a.col_num()..=z.col_num()).contains(&col) && (a.row_num() + 1..=z.row_num()).contains(&row);
        inside.then(|| (if t.display_name().is_empty() { t.name() } else { t.display_name() }).to_string())
    })
}

/// The references to the row of the formula in a table as Excel shows them:
/// `果物[[#This Row],[数量]]` (as the file holds it) is `[@数量]` in the table
/// itself and `果物[@数量]` elsewhere; `[@[単 価]]` for a name with spaces or
/// signs, `[@[数量]:[単価]]` for several columns. Strings stay as they are.
fn this_row_shown(text: &str, own: Option<&str>) -> String {
    static THIS_ROW: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)([\p{L}_\\][\p{L}\p{N}_.]*)?\[\[#This Row\],\s*(\[[^\[\]]*\](?::\[[^\[\]]*\])?|[^\[\]]+)\]").unwrap()
    });
    if !text.to_ascii_lowercase().contains("#this row") {
        return text.to_string();
    }
    let simple = |name: &str| name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    text.split('"')
        .enumerate()
        .map(|(i, part)| {
            if i % 2 == 1 {
                return part.to_string();
            }
            THIS_ROW
                .replace_all(part, |c: &regex::Captures| {
                    let table = c.get(1).map(|m| m.as_str());
                    let cols = c[2].trim();
                    let inner = if cols.starts_with('[') {
                        match cols.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                            Some(one) if !one.contains("]:[") && simple(one) => one.to_string(),
                            _ => cols.to_string(),
                        }
                    } else if simple(cols) {
                        cols.to_string()
                    } else {
                        format!("[{cols}]")
                    };
                    let prefix = match table {
                        Some(t) if own.is_none_or(|o| !o.eq_ignore_ascii_case(t)) => t,
                        _ => "",
                    };
                    format!("{prefix}[@{inner}]")
                })
                .into_owned()
        })
        .collect::<Vec<_>>()
        .join("\"")
}

// ---- formulas as files spell them ----

/// A formula a script wrote, as the file has to hold it: Excel reads the
/// functions newer than Excel 2007 only with their prefix (`_xlfn.XLOOKUP`)
/// and shows #NAME? without it. Formulas that need nothing stay as written.
pub fn formula_to_file(text: &str) -> String {
    let body = text.strip_prefix('=').unwrap_or(text);
    let Ok(e) = gridcraft_formula::parse(body) else { return body.to_string() };
    let mut differs = false;
    e.walk(&mut |x| {
        differs |= match x {
            Expr::Call(name, _) => name == "LET" || name == "LAMBDA" || gridcraft_xlsx_formulas::tables::file_function_name(name).is_some(),
            Expr::Unary(gridcraft_formula::UnOp::Spill | gridcraft_formula::UnOp::At | gridcraft_formula::UnOp::Trim(_), _) => true,
            Expr::Struct(_) => true,
            _ => false,
        }
    });
    // A prefix the script wrote itself is kept by the rewrite too.
    if differs { fmla::text_to_file(body) } else { body.to_string() }
}

/// A formula of the file as Excel shows it (and scripts write it): without
/// the prefixes.
pub fn formula_from_file(text: &str) -> String {
    let body = text.strip_prefix('=').unwrap_or(text);
    if !body.to_ascii_lowercase().contains("_xl") {
        return body.to_string();
    }
    fmla::from_file(body)
}

/// A computed number as text (no binary noise: 15 significant digits).
fn fmt_calc(n: f64) -> String {
    let s = format!("{:.15e}", n);
    let v: f64 = s.parse().unwrap_or(n);
    let r: f64 = format!("{v:.15}").parse().unwrap_or(v);
    fmt_num(super::numfmt::general(r).parse().unwrap_or(r))
}

#[cfg(test)]
mod tests;
