use super::*;

#[test]
fn what_is_cut_apart() {
    let ins = Lines { columns: false, at: 3, count: 1, insert: true };
    assert!(ins.cuts(2, 5));
    assert!(!ins.cuts(3, 5));
    assert!(!ins.cuts(1, 2));
    let del = Lines { columns: false, at: 3, count: 2, insert: false };
    assert!(del.cuts(4, 8));
    assert!(!del.cuts(3, 4));
    assert!(del.cuts(2, 5));
    assert!(!del.cuts(5, 8));
    assert!(del.cuts(1, 3));
    assert_eq!(del.span("B2:C9"), Some((2, 9)));
    assert_eq!(del.span("B:C"), Some((1, MAX_ROWS)));
}
