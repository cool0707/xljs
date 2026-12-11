//! xljs: the shape of a formula. This file is xljs's.
//!
//! The formulas of a filled column (`=D2*E2`, `=D3*E3`, …) are one formula as R1C1 writes it
//! (`=RC[-2]*RC[-1]`), but a tree holds its references as addresses, so each row had a tree of
//! its own. Two formulas have the same *shape* when their trees are equal once every relative
//! row and column is read as a distance from the formula's cell. Such formulas can share one
//! tree: the tree of the first of them, with for each of the others the [`Shift`] from that
//! first cell to its own. What reads a shared tree (the evaluator, the collection of precedents)
//! moves the relative parts of its references by the shift ([`range`]); what needs the tree of
//! the cell itself is given a moved copy ([`moved`]).

use std::hash::{Hash, Hasher};

use gridcraft_core::{CellRef, MAX_COLS, MAX_ROWS, RangeRef};

use crate::ast::{Anchor, Expr, RefKind, Reference};

/// How far a formula's cell is from the cell its tree was written for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Shift {
    pub rows: i32,
    pub cols: i32,
}

impl Shift {
    /// The tree is the cell's own.
    pub const NONE: Shift = Shift { rows: 0, cols: 0 };

    /// The shift of a formula at `at` that shares the tree written for `base`.
    pub fn between(base: CellRef, at: CellRef) -> Shift {
        Shift { rows: at.row as i32 - base.row as i32, cols: at.col as i32 - base.col as i32 }
    }

    pub fn is_none(self) -> bool {
        self == Shift::NONE
    }
}

fn line(v: u32, abs: bool, d: i32, max: u32) -> Option<u32> {
    if abs {
        return Some(v);
    }
    let n = i64::from(v) + i64::from(d);
    (0..i64::from(max)).contains(&n).then_some(n as u32)
}

fn cell(a: &Anchor, s: Shift) -> Option<CellRef> {
    Some(CellRef::new(line(a.row, a.row_abs, s.rows, MAX_ROWS)?, line(a.col, a.col_abs, s.cols, MAX_COLS)?))
}

/// The range of `r` in a formula that is `s` away from the cell the tree was written for
/// ([`Reference::range`] of the moved reference). `None`: it leaves the sheet (`#REF!`), which
/// no formula of the same shape does.
pub fn range(r: &Reference, s: Shift) -> Option<RangeRef> {
    if s.is_none() {
        return Some(r.range());
    }
    Some(match &r.kind {
        RefKind::Cell(a) => RangeRef::cell(cell(a, s)?),
        RefKind::Range(a, b) => RangeRef::new(cell(a, s)?, cell(b, s)?),
        RefKind::Rows(r0, a0, r1, a1) => {
            let (r0, r1) = (line(*r0, *a0, s.rows, MAX_ROWS)?, line(*r1, *a1, s.rows, MAX_ROWS)?);
            RangeRef::rows(r0.min(r1), r0.max(r1))
        }
        RefKind::Cols(c0, a0, c1, a1) => {
            let (c0, c1) = (line(*c0, *a0, s.cols, MAX_COLS)?, line(*c1, *a1, s.cols, MAX_COLS)?);
            RangeRef::cols(c0.min(c1), c0.max(c1))
        }
    })
}

/// The tree of the formula itself: `e` with the relative parts of its references moved by `s`.
pub fn moved(e: &Expr, s: Shift) -> Expr {
    if s.is_none() { e.clone() } else { crate::adjust::shift_relative(e.clone(), i64::from(s.rows), i64::from(s.cols)) }
}

/// A row or column as a shape holds it: where it is when absolute, how far from the cell when
/// relative.
fn relative(v: u32, abs: bool, at: u32) -> (bool, i64) {
    (abs, if abs { i64::from(v) } else { i64::from(v) - i64::from(at) })
}

/// The reference as a shape holds it.
fn relative_kind(k: &RefKind, at: CellRef) -> (u8, [(bool, i64); 4]) {
    let anchor = |a: &Anchor| [relative(a.row, a.row_abs, at.row), relative(a.col, a.col_abs, at.col)];
    let none = (true, 0);
    match k {
        RefKind::Cell(a) => {
            let [r, c] = anchor(a);
            (0, [r, c, none, none])
        }
        RefKind::Range(a, b) => {
            let ([r0, c0], [r1, c1]) = (anchor(a), anchor(b));
            (1, [r0, c0, r1, c1])
        }
        RefKind::Rows(r0, a0, r1, a1) => (2, [relative(*r0, *a0, at.row), relative(*r1, *a1, at.row), none, none]),
        RefKind::Cols(c0, a0, c1, a1) => (3, [relative(*c0, *a0, at.col), relative(*c1, *a1, at.col), none, none]),
    }
}

/// Whether two nodes are the same but for their children: the same kind of node with the same
/// operator, name or literal, the same number of children, and references that are the same
/// seen from their cells.
fn same_node(a: &Expr, at_a: CellRef, b: &Expr, at_b: CellRef) -> bool {
    match (a, b) {
        (Expr::Number(x), Expr::Number(y)) => x.to_bits() == y.to_bits(),
        (Expr::Text(x), Expr::Text(y)) => x == y,
        (Expr::Bool(x), Expr::Bool(y)) => x == y,
        (Expr::Error(x), Expr::Error(y)) => x == y,
        (Expr::Missing, Expr::Missing) | (Expr::Paren(_), Expr::Paren(_)) => true,
        (Expr::Array(x), Expr::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| p.len() == q.len()),
        (Expr::Ref(x), Expr::Ref(y)) => x.sheet == y.sheet && relative_kind(&x.kind, at_a) == relative_kind(&y.kind, at_b),
        (Expr::Name(x), Expr::Name(y)) => x == y,
        (Expr::Struct(x), Expr::Struct(y)) => x == y,
        (Expr::Unary(x, _), Expr::Unary(y, _)) => x == y,
        (Expr::Binary(x, ..), Expr::Binary(y, ..)) => x == y,
        (Expr::Call(x, p), Expr::Call(y, q)) => x == y && p.len() == q.len(),
        (Expr::Invoke(_, p), Expr::Invoke(_, q)) => p.len() == q.len(),
        _ => false,
    }
}

/// Queues the children of `e`, the first on top.
fn children<'a>(e: &'a Expr, pending: &mut Vec<&'a Expr>) {
    match e {
        Expr::Array(rows) => pending.extend(rows.iter().flatten().rev()),
        Expr::Unary(_, x) | Expr::Paren(x) => pending.push(x),
        Expr::Binary(_, x, y) => {
            pending.push(y);
            pending.push(x);
        }
        Expr::Call(_, args) => pending.extend(args.iter().rev()),
        Expr::Invoke(callee, args) => {
            pending.extend(args.iter().rev());
            pending.push(callee);
        }
        Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Error(_) | Expr::Ref(_) | Expr::Name(_) | Expr::Struct(_) | Expr::Missing => {}
    }
}

/// Whether the formula `a` of the cell `at_a` and the formula `b` of the cell `at_b` have the same
/// shape: `b` is `a` moved by `Shift::between(at_a, at_b)`.
pub fn same(a: &Expr, at_a: CellRef, b: &Expr, at_b: CellRef) -> bool {
    // Two stacks walked in step (no recursion: a long chain of operators is as deep as it is
    // long). Nodes that are the same have the same number of children, so the stacks stay in step.
    let (mut pa, mut pb) = (vec![a], vec![b]);
    while let (Some(x), Some(y)) = (pa.pop(), pb.pop()) {
        if !same_node(x, at_a, y, at_b) {
            return false;
        }
        children(x, &mut pa);
        children(y, &mut pb);
    }
    pa.is_empty() && pb.is_empty()
}

/// A hash of the shape of the formula `e` of the cell `at`: equal for formulas of the same shape.
pub fn hash(e: &Expr, at: CellRef) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut pending = vec![e];
    while let Some(x) = pending.pop() {
        std::mem::discriminant(x).hash(&mut h);
        match x {
            Expr::Number(n) => n.to_bits().hash(&mut h),
            Expr::Text(t) => t.hash(&mut h),
            Expr::Bool(b) => b.hash(&mut h),
            Expr::Error(e) => e.hash(&mut h),
            Expr::Array(rows) => {
                rows.len().hash(&mut h);
                rows.first().map_or(0, Vec::len).hash(&mut h);
            }
            Expr::Ref(r) => {
                r.sheet.hash(&mut h);
                relative_kind(&r.kind, at).hash(&mut h);
            }
            Expr::Name(n) => n.hash(&mut h),
            Expr::Struct(s) => s.hash(&mut h),
            Expr::Unary(op, _) => op.hash(&mut h),
            Expr::Binary(op, ..) => op.hash(&mut h),
            Expr::Call(n, args) => {
                n.hash(&mut h);
                args.len().hash(&mut h);
            }
            Expr::Invoke(_, args) => args.len().hash(&mut h),
            Expr::Missing | Expr::Paren(_) => {}
        }
        children(x, &mut pending);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(s: &str) -> Expr {
        crate::parse(s).unwrap()
    }

    fn at(s: &str) -> CellRef {
        CellRef::parse(s).unwrap()
    }

    #[test]
    fn formulas_filled_down_have_one_shape() {
        let cases = [
            ("D2*E2", "F2", "D7*E7", "F7", true),
            ("D2*E2", "F2", "D7*E8", "F7", false),
            ("D2*$E$2", "F2", "D7*$E$2", "F7", true),
            ("D2*$E$2", "F2", "D7*$E$7", "F7", false),
            ("D2*$E2", "F2", "E7*$E7", "G7", true),
            ("D2*E$2", "F2", "D7*E$2", "F7", true),
            ("SUM(A$1:A2)", "B2", "SUM(A$1:A9)", "B9", true),
            ("SUM(A$1:A2)", "B2", "SUM(A$1:A9)", "C9", false),
            ("VLOOKUP(A2,$H:$K,2,FALSE)", "B2", "VLOOKUP(A40,$H:$K,2,FALSE)", "B40", true),
            ("VLOOKUP(A2,$H:$K,2,FALSE)", "B2", "VLOOKUP(A40,$H:$K,3,FALSE)", "B40", false),
            ("SUM(2:2)", "A1", "SUM(5:5)", "A4", true),
            ("SUM(B:B)", "A1", "SUM(C:C)", "B1", true),
            ("SUM(B:B)", "A1", "SUM(B:B)", "B1", false),
            ("Sheet2!A1+1", "A1", "Sheet2!A2+1", "A2", true),
            ("Sheet2!A1+1", "A1", "Sheet3!A2+1", "A2", false),
            ("IF(A2>0,\"x\",B2&\"-\"&C2)", "D2", "IF(A3>0,\"x\",B3&\"-\"&C3)", "D3", true),
            ("IF(A2>0,\"x\",B2&\"-\"&C2)", "D2", "IF(A3>0,\"y\",B3&\"-\"&C3)", "D3", false),
            ("{1,2;3,4}*A1", "B1", "{1,2;3,4}*A2", "B2", true),
            ("{1,2;3,4}*A1", "B1", "{1,2,3,4}*A2", "B2", false),
            ("LAMBDA(x,x+A1)(2)", "B1", "LAMBDA(x,x+A2)(2)", "B2", true),
            ("Table1[@Qty]*A1", "B1", "Table1[@Qty]*A2", "B2", true),
            ("-A1", "B1", "+A2", "B2", false),
            ("(A1)", "B1", "A2", "B2", false),
            ("1+2", "A1", "1+2", "Z9", true),
        ];
        for (a, at_a, b, at_b, expected) in cases {
            let (ta, tb) = (tree(a), tree(b));
            assert_eq!(same(&ta, at(at_a), &tb, at(at_b)), expected, "{a} at {at_a}, {b} at {at_b}");
            if expected {
                assert_eq!(hash(&ta, at(at_a)), hash(&tb, at(at_b)), "{a} at {at_a}, {b} at {at_b}");
                // The second formula is the first one moved.
                let s = Shift::between(at(at_a), at(at_b));
                assert_eq!(moved(&ta, s), tb, "{a} moved to {at_b}");
                for (ra, rb) in ta.references().iter().zip(tb.references()) {
                    assert_eq!(range(ra, s), Some(rb.range()));
                }
            }
        }
    }

    #[test]
    fn a_reference_moved_off_the_sheet_has_no_range() {
        let t = tree("A1+$B$2");
        let refs = t.references();
        assert_eq!(range(refs[0], Shift { rows: -1, cols: 0 }), None);
        assert_eq!(range(refs[1], Shift { rows: -1, cols: -1 }), Some(RangeRef::cell(CellRef::new(1, 1))));
    }

    #[test]
    fn a_long_chain_is_compared_without_recursion() {
        let a = tree(&vec!["A1"; 2500].join("+"));
        let b = tree(&vec!["A2"; 2500].join("+"));
        assert!(same(&a, at("B1"), &b, at("B2")));
        assert_eq!(hash(&a, at("B1")), hash(&b, at("B2")));
    }
}
