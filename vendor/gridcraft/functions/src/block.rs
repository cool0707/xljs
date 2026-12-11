//! xljs: a block of cells that many formulas of one calculation read.
//!
//! This file is xljs's. A function is given a range as an array of its values. The engine used
//! to build that array for every formula, and the lookups and the criteria functions then went
//! through all of it: 300 VLOOKUPs into a table of 60,000 rows copied the table 300 times and
//! compared 300 times 60,000 keys. A [`Block`] is the array of a range the engine keeps for one
//! calculation (the values can't change during it), with what was worked out of it, each made by
//! the first function that needs it:
//!
//! - an [`Exact`] index of a column or a row, for the lookups that match exactly (VLOOKUP, HLOOKUP,
//!   MATCH, XLOOKUP, XMATCH): where each distinct key is first and last;
//! - the [`Typed`] form, for the criteria functions (COUNTIF, SUMIFS…): every value as a small
//!   copyable slot, text as its number in a list of the block's distinct texts, so that a criterion
//!   is tested once for each distinct text and a cell's test is a look at a table.
//!
//! Both only speed up what the functions did before: the index answers where a scan would stop
//! (and the entry it finds is compared again as the scan compares), a criterion's answer for a
//! text is the one `Criterion::matches` gives.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gridcraft_core::{Array, CellError, Value};

use crate::criteria::Criterion;

/// The values of a range kept for one calculation, with what the functions worked out of them.
pub struct Block {
    array: Arc<Array>,
    typed: OnceLock<Typed>,
    exact: Mutex<HashMap<LineId, Arc<Exact>>>,
}

impl std::fmt::Debug for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Block").field("rows", &self.array.rows).field("cols", &self.array.cols).finish()
    }
}

/// A column or a row of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LineId {
    Column(usize),
    Row(usize),
}

impl Block {
    pub fn new(array: Arc<Array>) -> Block {
        Block { array, typed: OnceLock::new(), exact: Mutex::new(HashMap::new()) }
    }

    /// The values, row by row.
    pub fn array(&self) -> &Arc<Array> {
        &self.array
    }

    /// The values in their typed form, made at the first call.
    pub(crate) fn typed(&self) -> &Typed {
        self.typed.get_or_init(|| Typed::of(&self.array.data))
    }

    /// The index of the exact matches along `line`, made at the first call for it.
    pub(crate) fn exact(&self, line: LineId) -> Arc<Exact> {
        let mut kept = match self.exact.lock() {
            Ok(k) => k,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(ix) = kept.get(&line) {
            return Arc::clone(ix);
        }
        let a = &self.array;
        let ix = Arc::new(match line {
            LineId::Column(c) => Exact::of(a.data.iter().skip(c).step_by(a.cols.max(1))),
            LineId::Row(r) => Exact::of(a.data.iter().skip(r * a.cols).take(a.cols)),
        });
        kept.insert(line, Arc::clone(&ix));
        ix
    }
}

// ---------------------------------------------------------------------------------------------
// Windows

/// Rows of a kept block, given to a function in place of an array: the range a formula reads
/// when the engine keeps the columns it is in (a range that moves or grows with the row of its
/// formula is a different range in every formula, and no array is built for each). Only the
/// arguments [`reads_window`] names are given one.
#[derive(Clone, Debug)]
pub struct Window {
    pub block: Arc<Block>,
    /// The first row of the range in the block.
    pub row: usize,
    pub rows: usize,
}

impl Window {
    /// The window's values: `None` when it does not lie in its block.
    pub fn of(block: Arc<Block>, row: usize, rows: usize) -> Option<Window> {
        (rows > 0 && row.checked_add(rows)? <= block.array.rows).then_some(Window { block, row, rows })
    }

    pub fn cols(&self) -> usize {
        self.block.array.cols
    }

    pub fn len(&self) -> usize {
        self.rows * self.cols()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whether argument `i` of the function `name` may be a [`Window`]: the table of a lookup, the
/// ranges of the functions that count or add by criteria. They read it through [`Table`].
pub fn reads_window(name: &str, i: usize) -> bool {
    match name {
        "VLOOKUP" | "HLOOKUP" | "MATCH" | "XMATCH" => i == 1,
        "COUNTIF" => i == 0,
        "SUMIF" | "AVERAGEIF" => i == 0 || i == 2,
        "COUNTIFS" => i % 2 == 0,
        "SUMIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS" => i == 0 || i % 2 == 1,
        _ => false,
    }
}

/// The values of an argument that is a range, an array or a single value, as the functions
/// [`reads_window`] names read them: row by row, whether the argument is an array or a window.
pub(crate) struct Table<'a> {
    array: Cow<'a, Array>,
    /// The first row of the table in `array`.
    row: usize,
    pub(crate) rows: usize,
    pub(crate) cols: usize,
    /// The kept block `array` is of.
    pub(crate) block: Option<&'a Block>,
}

impl<'a> Table<'a> {
    pub(crate) fn of(arg: &'a crate::Arg) -> Table<'a> {
        if let Some(w) = &arg.window {
            let a = w.block.array.as_ref();
            return Table { array: Cow::Borrowed(a), row: w.row, rows: w.rows, cols: a.cols, block: Some(&w.block) };
        }
        let array = crate::util::as_array(&arg.value);
        let (rows, cols) = (array.rows, array.cols);
        Table { array, row: 0, rows, cols, block: arg.block() }
    }

    /// The first row of the table in its block.
    pub(crate) fn row(&self) -> usize {
        self.row
    }

    /// The values, row by row.
    pub(crate) fn data(&self) -> &[Value] {
        self.array.data.get(self.row * self.cols..(self.row + self.rows) * self.cols).unwrap_or(&[])
    }

    pub(crate) fn len(&self) -> usize {
        self.rows * self.cols
    }

    pub(crate) fn get(&self, r: usize, c: usize) -> Option<&Value> {
        if r < self.rows && c < self.cols { self.array.data.get((self.row + r) * self.cols + c) } else { None }
    }
}

// ---------------------------------------------------------------------------------------------
// Exact matches

/// Where each distinct value of a line is, by what an exact lookup compares: numbers by their
/// value, text without regard to case, logicals. The positions of a key are in rising order, so
/// the first and the last of them inside any stretch of the line are found by bisection (a
/// [`Window`] is a stretch of a kept column).
#[derive(Default)]
pub(crate) struct Exact {
    numbers: HashMap<u64, u32>,
    texts: HashMap<Arc<str>, u32>,
    bools: [Option<u32>; 2],
    /// Key `k` is at `positions[starts[k]..starts[k + 1]]`.
    starts: Vec<u32>,
    positions: Vec<u32>,
}

/// What the index knows of a needle.
pub(crate) enum Found {
    /// The first (or last) entry the needle may equal: the caller compares it.
    At(usize),
    /// No entry equals it.
    Nowhere,
    /// Not a value the index holds: the line is scanned.
    Unknown,
}

/// The bits a number is indexed by: `0.0` and `-0.0` are equal. `None`: NaN equals nothing.
fn number_key(n: f64) -> Option<u64> {
    if n.is_nan() { None } else { Some((n + 0.0).to_bits()) }
}

/// Text as an exact lookup compares it: two texts are equal when their characters are, each in
/// lowercase (the last level of `compare_text`, which alone says "equal").
fn fold(t: &str) -> Cow<'_, str> {
    if t.is_ascii() {
        if t.bytes().any(|b| b.is_ascii_uppercase()) { Cow::Owned(t.to_ascii_lowercase()) } else { Cow::Borrowed(t) }
    } else {
        Cow::Owned(t.chars().flat_map(char::to_lowercase).collect())
    }
}

impl Exact {
    fn of<'a>(values: impl Iterator<Item = &'a Value>) -> Exact {
        let mut ix = Exact::default();
        // The key of each entry (`NONE`: a value the index does not hold), then the entries by key.
        const NONE: u32 = u32::MAX;
        let mut keys: Vec<u32> = Vec::new();
        let mut count: Vec<u32> = Vec::new();
        for v in values {
            if keys.len() >= NONE as usize {
                break;
            }
            let next = count.len() as u32;
            let k = match v {
                Value::Number(n) => number_key(*n).map(|k| *ix.numbers.entry(k).or_insert(next)),
                Value::Text(t) => Some(match fold(t) {
                    // Text already in lowercase is the key itself: nothing is copied.
                    Cow::Borrowed(_) => *ix.texts.entry(Arc::clone(t)).or_insert(next),
                    Cow::Owned(f) => match ix.texts.get(f.as_str()) {
                        Some(k) => *k,
                        None => {
                            ix.texts.insert(Arc::from(f), next);
                            next
                        }
                    },
                }),
                Value::Bool(b) => Some(*ix.bools[usize::from(*b)].get_or_insert(next)),
                Value::Empty | Value::Error(_) | Value::Array(_) => None,
            };
            if let Some(k) = k {
                if k == next {
                    count.push(0);
                }
                if let Some(n) = count.get_mut(k as usize) {
                    *n += 1;
                }
            }
            keys.push(k.unwrap_or(NONE));
        }
        let mut starts = Vec::with_capacity(count.len() + 1);
        let mut total = 0u32;
        for n in &count {
            starts.push(total);
            total += n;
        }
        starts.push(total);
        let mut fill = starts.clone();
        let mut positions = vec![0u32; total as usize];
        for (i, k) in keys.iter().enumerate() {
            if let Some(at) = fill.get_mut(*k as usize) {
                if let Some(slot) = positions.get_mut(*at as usize) {
                    *slot = i as u32;
                }
                *at += 1;
            }
        }
        ix.starts = starts;
        ix.positions = positions;
        ix
    }

    /// The first entry (the last when `reverse`) of the stretch `from..to` of the line that may
    /// equal `x`.
    pub(crate) fn find(&self, x: &Value, reverse: bool, from: usize, to: usize) -> Found {
        let key = match x {
            Value::Number(n) => number_key(*n).and_then(|k| self.numbers.get(&k)).copied(),
            Value::Text(t) => self.texts.get(&*fold(t)).copied(),
            Value::Bool(b) => self.bools[usize::from(*b)],
            Value::Empty | Value::Error(_) | Value::Array(_) => return Found::Unknown,
        };
        let at = key.and_then(|k| {
            let k = k as usize;
            let all = self.positions.get(*self.starts.get(k)? as usize..*self.starts.get(k + 1)? as usize)?;
            if reverse {
                let n = all.partition_point(|p| (*p as usize) < to);
                all.get(n.checked_sub(1)?).copied().filter(|p| *p as usize >= from)
            } else {
                all.get(all.partition_point(|p| (*p as usize) < from)).copied().filter(|p| (*p as usize) < to)
            }
        });
        match at {
            Some(p) => Found::At(p as usize),
            None => Found::Nowhere,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Typed values

/// One value of a block. Text is its number in [`Typed::texts`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Slot {
    Empty,
    Number(f64),
    Text(u32),
    Bool(bool),
    Error(CellError),
}

/// The values of a block, row by row, in a form that is tested without touching a string.
pub(crate) struct Typed {
    pub(crate) slots: Vec<Slot>,
    /// The distinct texts of the block (told apart by their exact characters).
    pub(crate) texts: Vec<Arc<str>>,
}

impl Typed {
    fn of(values: &[Value]) -> Typed {
        let mut texts: Vec<Arc<str>> = Vec::new();
        let mut ids: HashMap<Arc<str>, u32> = HashMap::new();
        // The text before, with its number: runs of one text (and cells that share one string, as
        // the cells of a file's shared string do) are found without hashing.
        let mut last: Option<(Arc<str>, u32)> = None;
        let slots = values
            .iter()
            .map(|v| match v {
                Value::Empty => Slot::Empty,
                Value::Number(n) => Slot::Number(*n),
                Value::Bool(b) => Slot::Bool(*b),
                Value::Error(e) => Slot::Error(*e),
                // No cell holds an array; a function is given its first value.
                Value::Array(a) => match a.data.first() {
                    Some(Value::Number(n)) => Slot::Number(*n),
                    Some(Value::Bool(b)) => Slot::Bool(*b),
                    Some(Value::Error(e)) => Slot::Error(*e),
                    _ => Slot::Empty,
                },
                Value::Text(t) => {
                    if let Some((l, id)) = &last
                        && (Arc::ptr_eq(l, t) || l == t)
                    {
                        return Slot::Text(*id);
                    }
                    let id = match ids.get(t) {
                        Some(id) => *id,
                        None => {
                            let id = texts.len() as u32;
                            texts.push(Arc::clone(t));
                            ids.insert(Arc::clone(t), id);
                            id
                        }
                    };
                    last = Some((Arc::clone(t), id));
                    Slot::Text(id)
                }
            })
            .collect();
        Typed { slots, texts }
    }

    /// Clears `mask` where the value does not meet `c`. `mask` is for the values from `from` on
    /// (all of the block, or the rows of a [`Window`]).
    pub(crate) fn keep_matching(&self, c: &Criterion, mask: &mut [bool], from: usize) {
        let text: Vec<bool> = self.texts.iter().map(|t| c.matches(&Value::Text(Arc::clone(t)))).collect();
        let empty = c.matches(&Value::Empty);
        for (m, s) in mask.iter_mut().zip(self.slots.iter().skip(from)) {
            if *m {
                *m = match *s {
                    Slot::Text(id) => text.get(id as usize).copied().unwrap_or(false),
                    Slot::Empty => empty,
                    Slot::Number(n) => c.matches(&Value::Number(n)),
                    Slot::Bool(b) => c.matches(&Value::Bool(b)),
                    Slot::Error(e) => c.matches(&Value::Error(e)),
                };
            }
        }
    }
}

/// Blocks shorter than this are scanned as before: an index or a typed copy would cost more than
/// it saves.
pub(crate) const MIN_LEN: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    fn block(values: Vec<Value>) -> Block {
        Block::new(Arc::new(Array::column(values)))
    }

    #[test]
    fn exact_index_knows_first_and_last() {
        let b = block(vec![
            Value::text("Apple"),
            Value::Number(2.0),
            Value::text("apple"),
            Value::Number(-0.0),
            Value::Bool(true),
            Value::Empty,
            Value::text("ÀB"),
            Value::Number(2.0),
            Value::Error(CellError::NA),
            Value::text("àb"),
        ]);
        let ix = b.exact(LineId::Column(0));
        let at = |x: Value, reverse| match ix.find(&x, reverse, 0, 10) {
            Found::At(p) => Some(p),
            Found::Nowhere => None,
            Found::Unknown => Some(usize::MAX),
        };
        assert_eq!((at(Value::text("APPLE"), false), at(Value::text("APPLE"), true)), (Some(0), Some(2)));
        assert_eq!((at(Value::Number(2.0), false), at(Value::Number(2.0), true)), (Some(1), Some(7)));
        assert_eq!(at(Value::Number(0.0), false), Some(3));
        assert_eq!(at(Value::Bool(true), false), Some(4));
        assert_eq!(at(Value::Bool(false), false), None);
        assert_eq!((at(Value::text("Àb"), false), at(Value::text("Àb"), true)), (Some(6), Some(9)));
        assert_eq!(at(Value::text("pear"), false), None);
        assert_eq!(at(Value::Number(f64::NAN), false), None);
        assert_eq!(at(Value::Empty, false), Some(usize::MAX));
        // The same index again.
        assert!(Arc::ptr_eq(&ix, &b.exact(LineId::Column(0))));
        // In a stretch of the line.
        let within = |x: Value, reverse, from, to| match ix.find(&x, reverse, from, to) {
            Found::At(p) => Some(p),
            Found::Nowhere => None,
            Found::Unknown => Some(usize::MAX),
        };
        assert_eq!((within(Value::text("apple"), false, 1, 10), within(Value::text("apple"), true, 1, 10)), (Some(2), Some(2)));
        assert_eq!((within(Value::text("apple"), false, 3, 10), within(Value::text("apple"), true, 0, 2)), (None, Some(0)));
        assert_eq!((within(Value::Number(2.0), false, 2, 8), within(Value::Number(2.0), true, 2, 7)), (Some(7), None));
        assert_eq!(within(Value::text("àb"), true, 0, 9), Some(6));
    }

    #[test]
    fn typed_values_answer_as_the_criterion_does() {
        let values = vec![
            Value::text("Apple"),
            Value::text("apple"),
            Value::text(""),
            Value::text("12"),
            Value::Number(12.0),
            Value::Number(0.1 + 0.2),
            Value::Bool(true),
            Value::Empty,
            Value::Error(CellError::Div0),
            Value::text("Apple"),
        ];
        let b = block(values.clone());
        assert_eq!(b.typed().texts.len(), 4);
        for c in ["apple", "a*", "<>apple", "12", ">5", "<>", "=", "", "*", "<>*", "TRUE", "#DIV/0!", "<b", "0.3", "<>12"] {
            let c = Criterion::parse(&Value::text(c));
            let mut mask = vec![true; values.len()];
            b.typed().keep_matching(&c, &mut mask, 0);
            let plain: Vec<bool> = values.iter().map(|v| c.matches(v)).collect();
            assert_eq!(mask, plain, "{c:?}");
            let mut part = vec![true; 5];
            b.typed().keep_matching(&c, &mut part, 3);
            assert_eq!(part, plain[3..8], "{c:?} from the fourth");
        }
    }
}
