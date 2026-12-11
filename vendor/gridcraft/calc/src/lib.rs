//! GridCraft's calculation engine: the evaluator (references, names, tables, LET/LAMBDA,
//! dynamic arrays) and dependency-driven recalculation with spills and cycle detection.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

// xljs: the cells as the engine reads and writes them.
pub mod cells;
pub mod eval;
// xljs: what the engine reads of a workbook apart from its cells.
pub mod outline;
mod precision;
pub mod recalc;
mod spill_index;
mod trimrange;
// xljs: functions the host defines.
pub mod user;

pub use cells::{CellView, Cells, FormulaData, with_cell};
pub use outline::Outline;
pub use eval::{Area, SPECIAL_FUNCTIONS, is_known_function};
pub use precision::DisplayedPrecision;
pub use recalc::{Calc, Key, evaluate, now_serial};
pub use user::{UserArg, UserCall, UserFunctions, UserFunctionsSlot};

// xljs: formulas that read the same block many times.
#[cfg(test)]
mod block_tests;
#[cfg(test)]
mod cells_tests;
// xljs: formulas of one shape that share a tree.
#[cfg(test)]
mod shape_tests;
#[cfg(test)]
mod tests;
