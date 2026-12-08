//! xljs: functions the host defines (user-defined functions: the `Function` procedures of a VBA
//! project, which a formula calls by name).
//!
//! A call to a name that is neither a worksheet function nor a defined name holding a LAMBDA is
//! handed to the [`UserFunctions`] of the [`crate::Calc`] (`Calc::user_functions`). Without
//! one, or when it does not know the name, the call is `#NAME?` as before.

use std::sync::Arc;

use gridcraft_core::{CellRef, Value};

use crate::Area;

/// An argument of a call to a user-defined function, as the formula gives it.
#[derive(Clone, Debug, PartialEq)]
pub enum UserArg {
    /// Left out (`=F(1,,3)`, or past the last one given): VBA's `IsMissing`.
    Missing,
    /// A value (an array for an array constant or an array formula's result).
    Value(Value),
    /// A reference: the areas it is made of (a `Range` in VBA), with their values (one area's
    /// values, row-major as an array; the first area's for a union).
    Ref { areas: Vec<Area>, value: Value },
}

/// A call to a user-defined function.
#[derive(Clone, Debug, PartialEq)]
pub struct UserCall<'a> {
    /// The name (in capitals, as the parser gives it; without `_xludf.`).
    pub name: &'a str,
    pub args: Vec<UserArg>,
    /// The cell whose formula calls it (`Application.Caller`).
    pub sheet: usize,
    pub at: CellRef,
}

/// Functions a host adds to the engine.
pub trait UserFunctions: Send + Sync {
    /// Whether `name` is one of them (case-insensitive, as worksheet functions are).
    fn has(&self, name: &str) -> bool;
    /// The value of `call`: `None` when the host does not know the function (`#NAME?`).
    fn call(&self, call: &UserCall) -> Option<Value>;
}

/// The user-defined functions of a [`crate::Calc`]: shared by its clones.
#[derive(Clone, Default)]
pub struct UserFunctionsSlot(pub Option<Arc<dyn UserFunctions>>);

impl UserFunctionsSlot {
    pub fn new(f: impl UserFunctions + 'static) -> Self {
        UserFunctionsSlot(Some(Arc::new(f)))
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.as_ref().is_some_and(|f| f.has(name))
    }

    pub(crate) fn call(&self, call: &UserCall) -> Option<Value> {
        self.0.as_ref().filter(|f| f.has(call.name))?.call(call)
    }
}

impl std::fmt::Debug for UserFunctionsSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "UserFunctions(..)" } else { "None" })
    }
}
