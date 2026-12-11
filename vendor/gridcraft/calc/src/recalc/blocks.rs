//! xljs: the blocks kept for one calculation. This file is xljs's.
//!
//! A formula that reads a range as an array (a lookup's table, the ranges of SUMIFS, an array
//! operation over a column) had the array built for it, and the next formula reading the same
//! range had it built again. The values of the cells can't change while a pass runs (a constant
//! stays, a formula keeps the result the pass gave it), so the pass keeps the array of a range
//! from its second read on, as a [`Block`], which the functions hang their indexes on.
//!
//! What is kept is only what the next read would build again, value for value:
//! - nothing during iterative calculation (a read there depends on the round);
//! - not a block that holds a spilled value, and a block is dropped when an array of this pass
//!   spills into it;
//! - not a block whose read met a formula in progress (a circular reference) or was abandoned for
//!   a formula calculated first: the values of such a read are not the cells' final ones.
//!
//! A range read once is not kept (a formula per row that reads its own row's cells would keep as
//! many arrays as there are rows), nor are small ones.

use std::sync::Arc;

use gridcraft_core::RangeRef;
use gridcraft_functions::Block;

use super::graph::{HashMap, HashSet};

/// Ranges of fewer cells are read as before.
pub(super) const MIN_CELLS: u64 = 32;
/// Cells the kept blocks may hold together. Past it they are all dropped and keeping starts over.
const MAX_KEPT_CELLS: u64 = 4_000_000;
/// Ranges remembered as read once. Past it the memory starts over.
const MAX_SEEN: usize = 200_000;

#[derive(Default)]
pub(super) struct Blocks {
    kept: HashMap<(usize, RangeRef), Arc<Block>>,
    /// Ranges read once.
    seen: HashSet<(usize, RangeRef)>,
    cells: u64,
}

/// What the pass knows of a range a formula reads.
pub(super) enum Known {
    Kept(Arc<Block>),
    /// Read for the first time: it is read as before.
    First,
    /// Read before: worth keeping.
    Again,
}

// For the tests that calculate the same formulas with and without the kept blocks.
#[cfg(test)]
thread_local! {
    static OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static KEPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Runs `f` with nothing kept: every range is read as it was before there were blocks.
#[cfg(test)]
pub(crate) fn without<R>(f: impl FnOnce() -> R) -> R {
    OFF.with(|o| o.set(true));
    let r = f();
    OFF.with(|o| o.set(false));
    r
}

/// The blocks kept on this thread since the last call.
#[cfg(test)]
pub(crate) fn kept_since() -> usize {
    KEPT.with(|k| k.replace(0))
}

impl Blocks {
    pub(super) fn known(&mut self, sheet: usize, range: RangeRef) -> Known {
        #[cfg(test)]
        if OFF.with(std::cell::Cell::get) {
            return Known::First;
        }
        let key = (sheet, range);
        if let Some(b) = self.kept.get(&key) {
            return Known::Kept(Arc::clone(b));
        }
        if self.seen.len() >= MAX_SEEN {
            self.seen.clear();
        }
        if self.seen.insert(key) { Known::First } else { Known::Again }
    }

    pub(super) fn keep(&mut self, sheet: usize, range: RangeRef, block: &Arc<Block>) {
        let cells = range.count();
        if cells > MAX_KEPT_CELLS {
            return;
        }
        if self.cells + cells > MAX_KEPT_CELLS {
            self.kept.clear();
            self.cells = 0;
        }
        if self.kept.insert((sheet, range), Arc::clone(block)).is_none() {
            self.cells += cells;
            #[cfg(test)]
            KEPT.with(|k| k.set(k.get() + 1));
        }
    }

    /// An array of this pass spilled over `area`: the blocks it reaches are not the cells' values
    /// any more.
    pub(super) fn spilled(&mut self, sheet: usize, area: RangeRef) {
        if self.kept.is_empty() {
            return;
        }
        let cells = &mut self.cells;
        self.kept.retain(|(s, r), _| {
            let stays = *s != sheet || !r.intersects(&area);
            if !stays {
                *cells = cells.saturating_sub(r.count());
            }
            stays
        });
    }
}
