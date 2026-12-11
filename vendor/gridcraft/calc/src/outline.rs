//! xljs: what the engine reads of a workbook apart from its cells.
//!
//! This file is xljs's. With the cells behind [`crate::Cells`], the engine still read the rest
//! (sheets, names, tables, merged cells, hidden rows, formats, settings) from a
//! [`gridcraft_model::Workbook`], which a host that keeps its workbook elsewhere had to build and
//! keep up to date only for that. [`Outline`] is those reads, one method for each question the
//! engine asks; `Workbook` is one implementation of it (at the end of this file), and `Cells` has
//! it as its supertrait, so whatever holds the cells answers these too.
//!
//! The model's value types (`Table`, `DefinedName`, `CalcSettings`, `PhoneticString`) are still
//! what some answers are given in: as plain data, borrowed from a host that keeps them and built
//! for the call by one that does not.

use std::borrow::Cow;
use std::path::Path;

use gridcraft_core::{CellRef, DateSystem, RangeRef};
use gridcraft_model::{CalcSettings, DefinedName, PhoneticString, Table, Workbook};

/// Everything of a workbook the engine reads that is not a cell.
///
/// Sheets are numbered from 0 in the order of their tabs, and every method that takes a sheet
/// takes that number. A sheet "exists" when its number is below [`Outline::sheet_count`]; each
/// method says what it answers for one that does not. Rows and columns are numbered from 0.
///
/// The answers must not change while the engine runs (one calculation, one evaluation). After a
/// change of the sheets, the names or the tables the host rebuilds the graph
/// ([`crate::Calc::rebuild_in`]), as it did when it changed them in a `Workbook`.
pub trait Outline {
    /// How many sheets the workbook has, hidden ones and all.
    fn sheet_count(&self) -> usize;

    /// The number of the sheet called `name`. The name comes as a formula means it: without the
    /// quotes of `'My sheet'!A1` and with `''` already read as `'`. ASCII letters match in either
    /// case and nothing else is folded (the model compares with `eq_ignore_ascii_case`); the
    /// first sheet that matches counts.
    fn sheet_index(&self, name: &str) -> Option<usize>;

    /// The name of a sheet, as its tab shows it (`CELL("filename")`, `CELL("sheetname")`).
    /// `None`: the sheet does not exist.
    fn sheet_name(&self, sheet: usize) -> Option<Cow<'_, str>>;

    /// Whether serial numbers count from 1900 or from 1904. Read for every date a formula
    /// works out: keep it cheap.
    fn date_system(&self) -> DateSystem;

    /// The calculation settings: automatic or manual, iterative calculation with its limits, and
    /// precision as displayed. Read once for each calculation and each evaluation.
    fn calc_settings(&self) -> CalcSettings;

    /// The defined name `name` as a formula on sheet `sheet` sees it: the one scoped to that
    /// sheet, or else the one of the workbook. A name scoped to another sheet is not seen. ASCII
    /// letters match in either case (`eq_ignore_ascii_case`). `name` has no sheet prefix: for
    /// `Sheet2!Total` the engine asks for `Total` with the number of `Sheet2`.
    ///
    /// The engine reads `formula` (without a leading `=`) and `scope` of the answer: the
    /// definition is evaluated on the sheet of `scope`, and on the sheet of the formula that uses
    /// it when `scope` is `None`.
    fn name(&self, name: &str, sheet: usize) -> Option<Cow<'_, DefinedName>>;

    /// The table called `name` with the number of its sheet, wherever it is. ASCII letters match
    /// in either case; when several match, the first of the first sheet that has one.
    ///
    /// The engine reads `range`, `header_row`, `totals_row` and `columns` (their names and how
    /// many there are) of a table.
    fn table(&self, name: &str) -> Option<(usize, Cow<'_, Table>)>;

    /// The table whose range (header and totals rows included) holds the cell: the one a
    /// structured reference without a table name (`[@Price]`) means. `None`: no table there, or
    /// no such sheet.
    fn table_at(&self, sheet: usize, c: CellRef) -> Option<Cow<'_, Table>>;

    /// Whether the cell is inside a table ([`Outline::table_at`] finds one): an array does not
    /// spill from such a cell. Asked for each array a calculation lays out.
    fn in_table(&self, sheet: usize, c: CellRef) -> bool {
        self.table_at(sheet, c).is_some()
    }

    /// Whether any merged cell of the sheet overlaps `range`: an array does not spill over one.
    /// `false` for a sheet that does not exist. Asked for each array a calculation lays out.
    fn merged_in(&self, sheet: usize, range: RangeRef) -> bool;

    /// Whether the row is hidden, by hand or by a filter (a row of height 0 that is not marked
    /// hidden is not). SUBTOTAL 101 to 111 and AGGREGATE with an option that ignores hidden rows
    /// ask for each row they read: keep it cheap. `false` for a sheet that does not exist.
    fn row_hidden(&self, sheet: usize, row: u32) -> bool;

    /// Whether a filter hides the row: the row is hidden ([`Outline::row_hidden`]) and is either
    /// below the header row of the sheet's AutoFilter, down to the last row of its range, while
    /// that filter has a criterion, or a data row (not the header or totals row) of a table whose
    /// filter has a criterion. A row hidden by hand outside those rows is not filtered, and
    /// neither is a hidden row inside the range of a filter without criteria. SUBTOTAL 1 to 11
    /// asks for each row it reads: keep it cheap. `false` for a sheet that does not exist.
    fn row_filtered(&self, sheet: usize, row: u32) -> bool;

    /// The width of the column in characters of the default font, as the Column Width dialog
    /// shows it (two decimals); 0 for a hidden column. `CELL("width")` rounds it. The model
    /// answers 8.43 for a sheet that does not exist.
    fn column_width(&self, sheet: usize, col: u32) -> f64;

    /// Whether the sheet is protected. `false` for a sheet that does not exist.
    fn sheet_protected(&self, sheet: usize) -> bool;

    /// The number format code of the cell as the grid shows it: the cell's own format, or for a
    /// cell the host stores nothing for, that of its row, or else of its column; `General` when
    /// none is set. Precision as displayed asks for each result it rounds, `CELL("format")` for
    /// its cell. `""` for a sheet that does not exist.
    fn number_format(&self, sheet: usize, c: CellRef) -> Cow<'_, str>;

    /// Whether the cell's format has Locked set, which is so unless it was cleared, whether or
    /// not the sheet is protected (`CELL("protect")`). The format is found as for
    /// [`Outline::number_format`]. `false` for a sheet that does not exist.
    fn cell_locked(&self, sheet: usize, c: CellRef) -> bool;

    /// Whether the cell's format has Hidden set (Format Cells, Protection), whether or not the
    /// sheet is protected: FORMULATEXT does not show the formula of such a cell on a sheet that
    /// is ([`Outline::sheet_protected`]). `false` for a sheet that does not exist.
    fn formula_hidden(&self, sheet: usize, c: CellRef) -> bool;

    /// The file the workbook was opened from or saved to, for `CELL("filename")`. `None`: it has
    /// none yet, and the function gives an empty text.
    fn source_path(&self) -> Option<&Path> {
        None
    }

    /// The furigana of a text, for PHONETIC: the entry whose `text` is exactly `text`, the first
    /// when several are. `None`: there is none, and PHONETIC gives the text itself as katakana.
    fn phonetic(&self, _text: &str) -> Option<Cow<'_, PhoneticString>> {
        None
    }
}

/// The model's own workbook: its sheets, names, tables and styles.
impl Outline for Workbook {
    #[inline]
    fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    fn sheet_index(&self, name: &str) -> Option<usize> {
        Workbook::sheet_index(self, name)
    }

    fn sheet_name(&self, sheet: usize) -> Option<Cow<'_, str>> {
        self.sheet(sheet).map(|s| Cow::Borrowed(s.name.as_str()))
    }

    #[inline]
    fn date_system(&self) -> DateSystem {
        self.date_system
    }

    #[inline]
    fn calc_settings(&self) -> CalcSettings {
        self.calc.clone()
    }

    fn name(&self, name: &str, sheet: usize) -> Option<Cow<'_, DefinedName>> {
        Workbook::name(self, name, sheet).map(Cow::Borrowed)
    }

    fn table(&self, name: &str) -> Option<(usize, Cow<'_, Table>)> {
        let (si, ti) = Workbook::table(self, name)?;
        Some((si, Cow::Borrowed(self.sheet(si)?.tables.get(ti)?)))
    }

    fn table_at(&self, sheet: usize, c: CellRef) -> Option<Cow<'_, Table>> {
        self.sheet(sheet)?.table_at(c).map(Cow::Borrowed)
    }

    #[inline]
    fn in_table(&self, sheet: usize, c: CellRef) -> bool {
        self.sheet(sheet).is_some_and(|s| s.tables.iter().any(|t| t.range.contains(c)))
    }

    #[inline]
    fn merged_in(&self, sheet: usize, range: RangeRef) -> bool {
        self.sheet(sheet).is_some_and(|s| s.merges.iter().any(|m| m.intersects(&range)))
    }

    #[inline]
    fn row_hidden(&self, sheet: usize, row: u32) -> bool {
        self.sheet(sheet).is_some_and(|s| s.is_row_hidden(row))
    }

    #[inline]
    fn row_filtered(&self, sheet: usize, row: u32) -> bool {
        self.sheet(sheet).is_some_and(|s| s.is_row_filtered(row))
    }

    fn column_width(&self, sheet: usize, col: u32) -> f64 {
        self.sheet(sheet).map_or(8.43, |s| gridcraft_model::points_to_chars(s.col_width(col) as f64))
    }

    fn sheet_protected(&self, sheet: usize) -> bool {
        self.sheet(sheet).is_some_and(|s| s.is_protected())
    }

    #[inline]
    fn number_format(&self, sheet: usize, c: CellRef) -> Cow<'_, str> {
        Cow::Borrowed(self.sheet(sheet).map_or("", |s| self.styles.get(s.style_id(c)).num_fmt.as_str()))
    }

    fn cell_locked(&self, sheet: usize, c: CellRef) -> bool {
        self.sheet(sheet).is_some_and(|s| self.styles.get(s.style_id(c)).protection.locked)
    }

    fn formula_hidden(&self, sheet: usize, c: CellRef) -> bool {
        self.sheet(sheet).is_some_and(|s| self.styles.get(s.style_id(c)).protection.hidden)
    }

    fn source_path(&self) -> Option<&Path> {
        self.source_path.as_deref()
    }

    fn phonetic(&self, text: &str) -> Option<Cow<'_, PhoneticString>> {
        self.phonetics.iter().find(|p| p.text == text).map(Cow::Borrowed)
    }
}
