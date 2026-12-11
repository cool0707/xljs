//! "Set precision as displayed" (File › Options › Advanced; `fullPrecision="0"` in `.xlsx`,
//! CalcPrecision in `.xls`): with it on, a number is stored as its cell's number format shows it,
//! and formulas read those rounded values. The rounding itself is the number format crate's
//! ([`gridcraft_numfmt::NumberFormat::round_as_displayed`]); this module looks up each cell's
//! format, parsing every style's code once.

use std::collections::HashMap;

use gridcraft_core::{CellRef, Value};
use gridcraft_numfmt::NumberFormat;

/// Rounds values to their cell's displayed precision, remembering each parsed format.
/// Styles don't change while it is used (one recalculation pass, one sweep of a workbook).
// xljs: the format is asked of the outline cell by cell (`Outline::number_format`) and
// remembered by its code; it was looked up in the workbook's styles and remembered by style.
#[derive(Default)]
pub struct DisplayedPrecision {
    /// Parsed format per code; `None` for General, which keeps the full value.
    formats: HashMap<Box<str>, Option<NumberFormat>>,
}

impl DisplayedPrecision {
    pub fn new() -> Self {
        Self::default()
    }

    /// `n` as the format of `c` on sheet `sheet` displays it (the cell's own style, else its
    /// row's, else its column's, as the grid shows it).
    pub fn round(&mut self, wb: &dyn crate::Outline, sheet: usize, c: CellRef, n: f64) -> f64 {
        if sheet >= wb.sheet_count() {
            return n;
        }
        let code = wb.number_format(sheet, c);
        if let Some(fmt) = self.formats.get(code.as_ref()) {
            return fmt.as_ref().map_or(n, |f| f.round_as_displayed(n));
        }
        let f = NumberFormat::parse_cached(&code);
        let fmt = (!f.is_general()).then_some(f);
        let r = fmt.as_ref().map_or(n, |f| f.round_as_displayed(n));
        self.formats.insert(code.into(), fmt);
        r
    }

    /// Like [`DisplayedPrecision::round`] for a value: only numbers change.
    pub fn round_value(&mut self, wb: &dyn crate::Outline, sheet: usize, c: CellRef, v: Value) -> Value {
        match v {
            Value::Number(n) => {
                let r = self.round(wb, sheet, c, n);
                // Bit-equal results keep the value as it was (no needless change for undo/diffs).
                if r.to_bits() == n.to_bits() { Value::Number(n) } else { Value::Number(r) }
            }
            v => v,
        }
    }
}
