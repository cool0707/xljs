//! xljs: one tree for the formulas of one shape. This file is xljs's.
//!
//! A column filled with a formula holds one formula as R1C1 writes it, but each cell had a tree
//! of its own (a tree holds addresses). [`Shapes`] is the list of the trees a host has, by shape
//! (`gridcraft_formula::shape`): [`Shapes::share`] gives a formula the tree of an earlier formula
//! of the same shape, with the shift from that formula's cell to its own (`Formula::shift`).
//! A host that never calls it has no shared tree, and nothing changes for it.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use gridcraft_core::CellRef;
use gridcraft_formula::{Expr, Shift, shape};

use crate::cell::Formula;

/// The trees formulas may share, each with the cell it was written for. A tree is listed while a
/// formula holds it.
#[derive(Default)]
pub struct Shapes {
    known: HashMap<u64, Vec<(Weak<Expr>, CellRef)>>,
    /// Entries of `known` when the ones without a tree were last dropped.
    swept: usize,
}

impl Shapes {
    /// Makes the formula `f` of the cell `at` share the tree of a formula of the same shape
    /// seen before; else its tree is the one later formulas of its shape share. A formula whose
    /// text did not parse, or that shares a tree already, is left as it is.
    pub fn share(&mut self, f: &mut Formula, at: CellRef) {
        if !f.shift.is_none() {
            return;
        }
        let Some(tree) = &f.expr else { return };
        let list = self.known.entry(shape::hash(tree, at)).or_default();
        list.retain(|(t, _)| t.strong_count() > 0);
        for (t, base) in list.iter() {
            let Some(t) = t.upgrade() else { continue };
            if Arc::ptr_eq(&t, tree) {
                return;
            }
            if shape::same(&t, *base, tree, at) {
                f.expr = Some(t);
                f.shift = Shift::between(*base, at);
                return;
            }
        }
        list.push((Arc::downgrade(tree), at));
        if self.known.len() > 2 * self.swept + 1024 {
            self.known.retain(|_, l| l.iter().any(|(t, _)| t.strong_count() > 0));
            self.swept = self.known.len();
        }
    }

    /// The trees listed (those no formula holds any more too, until they are dropped).
    pub fn len(&self) -> usize {
        self.known.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.known.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> CellRef {
        CellRef::parse(s).unwrap()
    }

    #[test]
    fn formulas_of_one_shape_share_a_tree_and_read_as_their_own() {
        let mut shapes = Shapes::default();
        let mut column: Vec<Formula> = (2..=50).map(|r| Formula::new(&format!("=IF(D{r}>$A$1,D{r}*E{r},SUM(D$2:D{r}))"))).collect();
        for (i, f) in column.iter_mut().enumerate() {
            shapes.share(f, CellRef::new(i as u32 + 1, 5));
        }
        assert_eq!(shapes.len(), 1);
        let first = column[0].expr.clone().unwrap();
        for (i, f) in column.iter().enumerate() {
            let r = i + 2;
            assert!(Arc::ptr_eq(f.expr.as_ref().unwrap(), &first));
            assert_eq!(f.shift, Shift { rows: i as i32, cols: 0 });
            // The formula reads as before: its text, and its tree for those who ask for it.
            let own = Formula::new(&format!("=IF(D{r}>$A$1,D{r}*E{r},SUM(D$2:D{r}))"));
            assert_eq!(f.text, own.text);
            assert_eq!(f.expr(), own.expr());
            assert_eq!(f.expr_arc().as_deref(), own.expr.as_deref());
            assert_eq!(f.with_expr(gridcraft_formula::print).unwrap(), own.text);
            assert_eq!(*f, own);
        }
        // Another shape, and the same shape in another column.
        let mut other = Formula::new("=D2+E2");
        shapes.share(&mut other, at("F2"));
        assert!(other.shift.is_none());
        let mut moved = Formula::new("=IF(G9>$A$1,G9*H9,SUM(G$2:G9))");
        shapes.share(&mut moved, at("I9"));
        assert!(Arc::ptr_eq(moved.expr.as_ref().unwrap(), &first));
        assert_eq!(moved.shift, Shift { rows: 7, cols: 3 });
        assert_eq!(shapes.len(), 2);
        // Once no formula holds a tree, the next formula of its shape brings its own.
        drop((column, moved, first));
        let mut again = Formula::new("=IF(D2>$A$1,D2*E2,SUM(D$2:D2))");
        shapes.share(&mut again, at("F2"));
        assert!(again.shift.is_none());
        assert_eq!(shapes.len(), 2);
    }
}
