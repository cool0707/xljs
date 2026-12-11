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
// Exact matches

/// First and last position of a key.
type Span = (u32, u32);

/// Where each distinct value of a line is first and last, by what an exact lookup compares:
/// numbers by their value, text without regard to case, logicals.
#[derive(Default)]
pub(crate) struct Exact {
    numbers: HashMap<u64, Span>,
    texts: HashMap<Arc<str>, Span>,
    bools: [Option<Span>; 2],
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
        let put = |slot: &mut Span, i: u32| slot.1 = i;
        for (i, v) in values.enumerate() {
            let Ok(i) = u32::try_from(i) else { break };
            match v {
                Value::Number(n) => {
                    if let Some(k) = number_key(*n) {
                        put(ix.numbers.entry(k).or_insert((i, i)), i);
                    }
                }
                Value::Text(t) => match fold(t) {
                    // Text already in lowercase is the key itself: nothing is copied.
                    Cow::Borrowed(_) => put(ix.texts.entry(Arc::clone(t)).or_insert((i, i)), i),
                    Cow::Owned(f) => match ix.texts.get_mut(f.as_str()) {
                        Some(slot) => put(slot, i),
                        None => {
                            ix.texts.insert(Arc::from(f), (i, i));
                        }
                    },
                },
                Value::Bool(b) => match &mut ix.bools[usize::from(*b)] {
                    Some(slot) => put(slot, i),
                    slot @ None => *slot = Some((i, i)),
                },
                Value::Empty | Value::Error(_) | Value::Array(_) => {}
            }
        }
        ix
    }

    /// The first entry (the last when `reverse`) that may equal `x`.
    pub(crate) fn find(&self, x: &Value, reverse: bool) -> Found {
        let span = match x {
            Value::Number(n) => number_key(*n).and_then(|k| self.numbers.get(&k)).copied(),
            Value::Text(t) => self.texts.get(&*fold(t)).copied(),
            Value::Bool(b) => self.bools[usize::from(*b)],
            Value::Empty | Value::Error(_) | Value::Array(_) => return Found::Unknown,
        };
        match span {
            Some((first, last)) => Found::At(if reverse { last } else { first } as usize),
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

    /// Clears `mask` where the value does not meet `c`. `mask` is as long as the block.
    pub(crate) fn keep_matching(&self, c: &Criterion, mask: &mut [bool]) {
        let text: Vec<bool> = self.texts.iter().map(|t| c.matches(&Value::Text(Arc::clone(t)))).collect();
        let empty = c.matches(&Value::Empty);
        for (m, s) in mask.iter_mut().zip(&self.slots) {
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
        let at = |x: Value, reverse| match ix.find(&x, reverse) {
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
            b.typed().keep_matching(&c, &mut mask);
            let plain: Vec<bool> = values.iter().map(|v| c.matches(v)).collect();
            assert_eq!(mask, plain, "{c:?}");
        }
    }
}
