//! xljs: the cells of a workbook as the engine reads and writes them.
//!
//! This file is xljs's. The engine used to reach into the cell store of
//! [`gridcraft_model::Workbook`] itself; a host whose own workbook holds the cells (xljs and RAS
//! keep them in umya-spreadsheet) had to copy every cell into that model and the results back.
//! [`Cells`] is what the engine needs of the cells instead: the recalculation, the evaluator and
//! the reading of legacy formulas go through it, and `Workbook` is one implementation of it (at
//! the end of this file, the only place that touches the cell store, the spilled values and the
//! spill areas of a `Sheet`).
//!
//! Everything that is not a cell (sheets and their order, names, tables, merged cells, hidden
//! rows, formats, the date system, the calculation settings) is asked of the same object through
//! [`crate::Outline`], the supertrait of [`Cells`].

use std::borrow::Cow;
use std::sync::Arc;

use gridcraft_core::{Array, CellRef, MAX_COLS, MAX_ROWS, RangeRef, Value};
use gridcraft_formula::{Expr, Shift};
use gridcraft_model::{Cell, Formula, Workbook};

/// The formula of a cell, as much as the engine reads of it. A host implements it for whatever
/// it keeps per formula; the engine asks only while it visits the cell.
pub trait FormulaData {
    /// The parsed formula. `None`: its text does not parse (the cell shows `#NAME?`).
    fn expr(&self) -> Option<Arc<Expr>>;
    /// The tree as the host holds it, with the shift that makes it this formula's (a host may
    /// keep one tree for the formulas of one shape: `gridcraft_formula::shape`). The engine
    /// evaluates it and collects its precedents without a tree of the formula's own.
    fn shared(&self) -> Option<(Arc<Expr>, Shift)> {
        self.expr().map(|e| (e, Shift::NONE))
    }
    /// The formula as the engine prints it, without the leading `=` (FORMULATEXT, and SUBTOTAL
    /// looking for nested SUBTOTALs).
    fn text(&self) -> Cow<'_, str>;
    /// The range a legacy array formula (Ctrl+Shift+Enter) was entered in; the formula is in its
    /// top-left cell. `None` for any other formula.
    fn array(&self) -> Option<RangeRef>;
}

impl FormulaData for Formula {
    fn expr(&self) -> Option<Arc<Expr>> {
        self.expr_arc()
    }
    fn shared(&self) -> Option<(Arc<Expr>, Shift)> {
        Formula::shared(self)
    }
    fn text(&self) -> Cow<'_, str> {
        Cow::Borrowed(&self.text)
    }
    fn array(&self) -> Option<RangeRef> {
        self.array
    }
}

/// One stored cell, as a visit shows it. It borrows from the host only for the call it is
/// passed to, so a host that keeps its values in another form can build the [`Value`] for the
/// visit.
#[derive(Clone, Copy)]
pub struct CellView<'a> {
    /// The constant, or the last result of the formula or the Python code.
    pub value: &'a Value,
    pub formula: Option<&'a dyn FormulaData>,
    /// Whether it is a Python cell (which has no formula); [`Cells::python_result`] has its
    /// result.
    pub python: bool,
}

impl CellView<'_> {
    /// Whether the cell holds a value, a formula or Python code (formats aside).
    pub fn has_content(&self) -> bool {
        !self.value.is_empty() || self.formula.is_some() || self.python
    }
}

/// The cells of a workbook, by sheet index and position, with the values dynamic arrays spilled.
///
/// *Stored cells* are the ones the host holds something for: a value, a formula, Python code, or
/// only a format (such a cell has an empty value). *Spilled values* are kept apart from them: the
/// cells a dynamic array fills beside its anchor hold nothing of their own. Each spilling formula
/// has a *spill area*, the range its array covers, anchor included. Every cell of a spill area
/// but the anchor has a spilled value, an empty one too: it is what keeps another array out.
///
/// Walks go row by row, each row from left to right, and pass only what is stored; a visitor
/// returns `false` to stop. A visitor may read again (a formula a range read meets is calculated
/// on the spot), so reads must be re-entrant; the engine does not write while it reads.
///
/// The sheet indexes are those of [`crate::Outline`]. A sheet that does not exist has no cells,
/// and writes to it do nothing.
pub trait Cells: crate::Outline {
    /// Calls `f` with the cell stored at `c`; not at all when none is stored there.
    fn cell(&self, sheet: usize, c: CellRef, f: &mut dyn FnMut(CellView<'_>));

    /// Calls `f` with each stored cell of `range`, until it returns `false`.
    fn walk(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool);

    /// Calls `f` with each stored cell of the sheet, until it returns `false`.
    fn walk_sheet(&self, sheet: usize, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
        self.walk(sheet, RangeRef::new(CellRef::new(0, 0), CellRef::new(MAX_ROWS - 1, MAX_COLS - 1)), f);
    }

    /// The smallest range that holds every stored cell and every spill area of the sheet. `None`:
    /// it has neither.
    fn used_range(&self, sheet: usize) -> Option<RangeRef>;

    /// The kept result of the Python cell at `c`, as the cell shows it (an array spills from the
    /// cell). `None`: not a Python cell, or it has no result yet.
    fn python_result(&self, _sheet: usize, _c: CellRef) -> Option<Value> {
        None
    }

    /// The value spilled into `c` by the last calculation (it may be empty). `None`: nothing was
    /// spilled there.
    fn spilled(&self, sheet: usize, c: CellRef) -> Option<Value>;

    /// Calls `f` with each spilled value inside `range`, the empty ones too, until it returns
    /// `false`. The cost should follow the values inside the range, not all the sheet has.
    fn walk_spilled(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, &Value) -> bool);

    /// The spill area of the formula (or Python cell) at `anchor`. `None`: it spills nothing.
    fn spill_area(&self, sheet: usize, anchor: CellRef) -> Option<RangeRef>;

    /// Calls `f` with each spill area of the sheet (anchor, area) in the order of the anchors
    /// (row by row), until it returns `false`.
    fn walk_spill_areas(&self, sheet: usize, f: &mut dyn FnMut(CellRef, RangeRef) -> bool);

    /// Stores `value` as the value of the cell stored at `c`: the result of its formula or of
    /// its Python code. `None`: no cell is stored there, and nothing is written. Otherwise
    /// whether the value differs from the one the cell had.
    fn set_value(&mut self, sheet: usize, c: CellRef, value: Value) -> Option<bool>;

    /// Replaces the formula of the cell stored at `c`, which keeps its value (a formula read
    /// from a file, replaced by its dynamic-array reading). `false`: no cell is stored there.
    fn set_formula(&mut self, sheet: usize, c: CellRef, formula: Formula) -> bool;

    /// Lays out the array the formula at `anchor` spills: `values` (row by row) become the
    /// spilled values of `area`, all but the first, which is the anchor's own value, and `area`
    /// becomes the anchor's spill area. An empty value is spilled like any other. The engine has
    /// removed the anchor's previous spill.
    fn set_spill(&mut self, sheet: usize, anchor: CellRef, area: RangeRef, values: &Array);

    /// Forgets the spill area of `anchor` and removes the spilled values inside it. Returns the
    /// area; `None`: the anchor had none.
    fn remove_spill(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef>;

    /// Removes every spilled value and every spill area of the sheet (before a calculation of
    /// everything, which lays them out again).
    fn clear_spills(&mut self, sheet: usize);

    // What follows is worked out from the methods above; a host overrides what it can answer
    // faster.

    /// What the cell shows: the value stored there, or else the one spilled into it.
    fn value(&self, sheet: usize, c: CellRef) -> Value {
        let own = with_cell(self, sheet, c, |v| (!v.value.is_empty() || v.formula.is_some()).then(|| v.value.clone())).flatten();
        own.or_else(|| self.spilled(sheet, c)).unwrap_or_default()
    }

    /// The value of the cell stored at `c`. `None`: no cell is stored there.
    fn stored(&self, sheet: usize, c: CellRef) -> Option<Value> {
        with_cell(self, sheet, c, |v| v.value.clone())
    }

    /// Whether a cell with a value, a formula or Python code is stored at `c`.
    fn has_content(&self, sheet: usize, c: CellRef) -> bool {
        with_cell(self, sheet, c, |v| v.has_content()).unwrap_or(false)
    }

    /// Whether the cell at `c` has a formula (one that does not parse too).
    fn has_formula(&self, sheet: usize, c: CellRef) -> bool {
        with_cell(self, sheet, c, |v| v.formula.is_some()).unwrap_or(false)
    }

    /// The parsed formula of the cell at `c`. `None`: no formula, or one that does not parse.
    fn formula_expr(&self, sheet: usize, c: CellRef) -> Option<Arc<Expr>> {
        with_cell(self, sheet, c, |v| v.formula.and_then(FormulaData::expr)).flatten()
    }

    /// The text of the formula of the cell at `c`, without the leading `=`.
    fn formula_text(&self, sheet: usize, c: CellRef) -> Option<String> {
        with_cell(self, sheet, c, |v| v.formula.map(|f| f.text().into_owned())).flatten()
    }

    /// The range of the legacy array formula in the cell at `c` ([`FormulaData::array`]).
    fn formula_array(&self, sheet: usize, c: CellRef) -> Option<RangeRef> {
        with_cell(self, sheet, c, |v| v.formula.and_then(FormulaData::array)).flatten()
    }
}

/// Runs `f` on the cell stored at `c` ([`Cells::cell`], with a result). `None`: no cell is
/// stored there.
pub fn with_cell<B: Cells + ?Sized, R>(book: &B, sheet: usize, c: CellRef, f: impl FnOnce(CellView<'_>) -> R) -> Option<R> {
    let (mut f, mut out) = (Some(f), None);
    book.cell(sheet, c, &mut |view| {
        if let Some(f) = f.take() {
            out = Some(f(view));
        }
    });
    out
}

// Spilled values the `Workbook` implementation looked at on this thread, for the tests that
// check a read beside a large spill walks none of it.
#[cfg(test)]
thread_local! {
    static SPILL_LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn spill_looks() -> usize {
    SPILL_LOOKS.with(std::cell::Cell::get)
}

fn view(cell: &Cell) -> CellView<'_> {
    CellView { value: &cell.value, formula: cell.formula.as_deref().map(|f| f as &dyn FormulaData), python: cell.py.is_some() }
}

/// The model's own workbook holds the cells in its sheets: a cell store, a map of the spilled
/// values and one of the spill areas.
impl Cells for Workbook {
    #[inline]
    fn cell(&self, sheet: usize, c: CellRef, f: &mut dyn FnMut(CellView<'_>)) {
        if let Some(cell) = self.sheet(sheet).and_then(|s| s.cells.get(c)) {
            f(view(cell));
        }
    }

    #[inline]
    fn walk(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
        let Some(sh) = self.sheet(sheet) else { return };
        for (c, cell) in sh.cells.iter_range(range) {
            if !f(c, view(cell)) {
                break;
            }
        }
    }

    #[inline]
    fn walk_sheet(&self, sheet: usize, f: &mut dyn FnMut(CellRef, CellView<'_>) -> bool) {
        let Some(sh) = self.sheet(sheet) else { return };
        for (c, cell) in sh.cells.iter() {
            if !f(c, view(cell)) {
                break;
            }
        }
    }

    fn used_range(&self, sheet: usize) -> Option<RangeRef> {
        self.sheet(sheet).and_then(|s| s.used_range())
    }

    fn python_result(&self, sheet: usize, c: CellRef) -> Option<Value> {
        self.sheet(sheet)?.cells.get(c)?.py.as_ref()?.result_value()
    }

    fn spilled(&self, sheet: usize, c: CellRef) -> Option<Value> {
        self.sheet(sheet)?.spill.get(&c).cloned()
    }

    /// Values outside the range are not walked: with fewer rows in the range than spilled values,
    /// each row is looked up on its own; otherwise one ordered scan visits each spilled value at
    /// most once.
    #[inline]
    fn walk_spilled(&self, sheet: usize, range: RangeRef, f: &mut dyn FnMut(CellRef, &Value) -> bool) {
        let Some(sh) = self.sheet(sheet) else { return };
        if sh.spill.is_empty() {
            return;
        }
        // How many values were looked at, which the tests read.
        let mut _seen = 0usize;
        if (range.height() as usize) < sh.spill.len() {
            // Nothing between the first and the last cell of the range: no row has any.
            if range.height() == 1 || sh.spill.range(range.start..=range.end).next().is_some() {
                'rows: for row in range.start.row..=range.end.row {
                    for (c, v) in sh.spill.range(CellRef::new(row, range.start.col)..=CellRef::new(row, range.end.col)) {
                        _seen += 1;
                        if !f(*c, v) {
                            break 'rows;
                        }
                    }
                }
            }
        } else {
            for (c, v) in sh.spill.range(range.start..=range.end) {
                _seen += 1;
                if range.contains(*c) && !f(*c, v) {
                    break;
                }
            }
        }
        #[cfg(test)]
        SPILL_LOOKS.with(|n| n.set(n.get() + _seen));
    }

    #[inline]
    fn spill_area(&self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        self.sheet(sheet)?.spill_ranges.get(&anchor).copied()
    }

    #[inline]
    fn walk_spill_areas(&self, sheet: usize, f: &mut dyn FnMut(CellRef, RangeRef) -> bool) {
        let Some(sh) = self.sheet(sheet) else { return };
        for (anchor, area) in &sh.spill_ranges {
            if !f(*anchor, *area) {
                break;
            }
        }
    }

    #[inline]
    fn set_value(&mut self, sheet: usize, c: CellRef, value: Value) -> Option<bool> {
        let cell = self.sheet_mut(sheet)?.cells.get_mut(c)?;
        let changed = cell.value != value;
        if changed {
            cell.value = value;
        }
        Some(changed)
    }

    fn set_formula(&mut self, sheet: usize, c: CellRef, formula: Formula) -> bool {
        let Some(cell) = self.sheet_mut(sheet).and_then(|s| s.cells.get_mut(c)) else { return false };
        cell.formula = Some(Arc::new(formula));
        true
    }

    fn set_spill(&mut self, sheet: usize, anchor: CellRef, area: RangeRef, values: &Array) {
        let Some(sh) = self.sheet_mut(sheet) else { return };
        for (index, cell) in area.iter().enumerate() {
            if cell != anchor {
                sh.spill.insert(cell, values.data.get(index).cloned().unwrap_or_default());
            }
        }
        sh.spill_ranges.insert(anchor, area);
    }

    fn remove_spill(&mut self, sheet: usize, anchor: CellRef) -> Option<RangeRef> {
        let sh = self.sheet_mut(sheet)?;
        let area = sh.spill_ranges.remove(&anchor)?;
        sh.clear_spill(area);
        Some(area)
    }

    fn clear_spills(&mut self, sheet: usize) {
        // Not through `sheet_mut` when there is nothing to remove: it copies a shared sheet.
        if self.sheet(sheet).is_some_and(|s| !s.spill_ranges.is_empty() || !s.spill.is_empty())
            && let Some(sh) = self.sheet_mut(sheet)
        {
            sh.spill.clear();
            sh.spill_ranges.clear();
        }
    }

    #[inline]
    fn value(&self, sheet: usize, c: CellRef) -> Value {
        self.sheet(sheet).map(|s| s.value(c)).unwrap_or_default()
    }
}
