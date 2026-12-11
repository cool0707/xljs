# vendor/gridcraft

The formula engine of xljs (`book.calculate()`, `cell.calc()`): a part of
[GridCraft](https://github.com/storytold/gridcraft), a spreadsheet application in Rust,
copied here and changed where Japanese Excel differs. `docs/design/calc-design.md` says how
xljs uses it and why it is copied rather than depended on.

- Source: https://github.com/storytold/gridcraft, commit
  `8bde636f272cb5ac1d9b945cecf17791febe605d` (2026-11-14, version 0.19.1).
- License: MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`). The regional format
  data in `core/src/region.rs` follows Unicode CLDR (Unicode License v3, in `NOTICE`).

## What is here

| Directory | GridCraft's | What it is |
|---|---|---|
| `core/` | `crates/core` | Cell addresses, values, errors, date serials |
| `formula/` | `crates/formula` | The formula language: lexer, parser, printer, reference adjustment |
| `functions/` | `crates/functions` | The worksheet functions (about 490) |
| `numfmt/` | `crates/numfmt` | Number formats, for `TEXT()` |
| `model/` | `crates/model` | The document model the engine calculates on |
| `calc/` | `crates/calc` | Evaluator, dependency graph, recalculation, spills |
| `xlsx-formulas/` | three files of `crates/xlsx` | How formulas are spelled in files (`_xlfn.`) and how legacy formulas are read (implicit intersection) |

Only `src/` of each crate is copied (no integration tests, benches or fixtures). The rest of
GridCraft (its xlsx reader and writer, charts, PDF, the engine of commands, the UI) is not here.

## Changes

Each change is marked with a comment that starts with `xljs:`.

- **Manifests** (`*/Cargo.toml`): written for this tree (GridCraft's inherit from its
  workspace). No `[lints]`.
- **`model/src/math.rs`** (new) stands in for the `gridcraft-math` crate (LaTeX equations laid
  out with RaTeX), which is not copied: no equation is laid out. `model/src/features.rs` uses it
  under the old name; the tests of the equation cache, which need the real layout, are removed.
- **`xlsx-formulas/`**: `src/lib.rs` is xljs's (the `FunctionInfo` type of `crates/xlsx/src/lib.rs`
  and what xljs calls of `array_formula.rs`: `apply_legacy` for the formulas of a file, `save_as`
  for the form a formula a script writes is saved in, `legacy_reading` for a formula as Excel
  shows it); `fmla.rs` is unchanged and `array_formula.rs` too but for `legacy`, which is
  `pub(crate)`; `tables.rs` is the list of functions that take the `_xlfn.` prefix, cut out of
  `crates/xlsx/src/tables.rs`.
- **`calc/src/recalc.rs`**: `Calc::seed`, so that `RAND()` does not draw the same numbers in
  every run. `Calc::changes`: while it is `Some`, the cells whose values a calculation
  changed (the results of formulas, the areas spills filled or left) are listed in it, for a host
  that draws only what changed (RAS on web).
- **`numfmt/src/parse.rs`, `render.rs`**: the Japanese date parts: `aaa` / `aaaa` (weekday),
  `g` / `gg` / `ggg` (era), `e` / `ee` (year in the era; GridCraft read `e` as the four-digit
  year) and `[$-ja-JP-x-gannen]` (元年). One assertion of `tests.rs` follows, with new ones.
  Numbers in kanji: a section with `[DBNum1]`, `[DBNum2]` or `[DBNum3]` writes its numbers, also
  those of dates, as Japanese Excel does (GridCraft ignored the tag), and `G/標準` is read as the
  General keyword, which is how Japanese Excel shows it.
- **`core/src/kanji.rs`** (new, with `pub mod kanji` in `lib.rs`): the kanji numerals themselves
  (一万二千三百四十五, 壱萬弐阡参百四拾伍, １万２千３百４十５, 一二三四五), for the number formats above,
  NUMBERSTRING and what xljs's own cells show (`src/api/numfmt.rs`).
- **`functions/src/text/japanese.rs`** (new): the byte functions (`LENB`, `LEFTB`, `RIGHTB`,
  `MIDB`, `REPLACEB`, `FINDB`, `SEARCHB`) count a full-width character as two bytes when the host
  asks (`gridcraft_functions::set_dbcs`); `ASC`, `JIS` and `DBCS` convert the width; `YEN`,
  `DATESTRING` and `NUMBERSTRING` are new. `functions/src/text.rs` registers them, `lib.rs`
  exports `set_dbcs`.

- **`core/Cargo.toml`**: the dependency on `js-sys` for wasm32, which `src/date.rs` uses there
  (`js_sys::Date::now()`): RAS builds the engine for the browser.
- **`core/src/parse.rs`** (`parse_time`): AM/PM is read only after a space, as Excel does (`7 a`
  is a time; `7a`, `7am` and `7:00a` stay text).
- **`calc/src/user.rs`** (new, with `pub mod user` in `lib.rs`): functions the host defines
  (user-defined functions, as RAS's stand-in for Excel has the `@udf` functions of a program).
  `Calc::user_functions` holds them; a call to a name that is neither a worksheet function nor a
  name holding a LAMBDA goes to `Host::user_function` (`eval/call.rs`, `user_call`), which the
  recalculation's host (`recalc/pass_host.rs`) passes to them. References are passed as
  references with their values; `_xludf.` is taken off the name. Without them, such a call is
  `#NAME?` as before. A call to such a name no longer makes its formula dynamic (calculated on
  every change, `eval/special.rs`, `precedents`) unless a defined name has that name or the
  formula has a LET or a LAMBDA: a user-defined function depends on its arguments only, as
  Excel's that are not volatile.

- **`calc/src/cells.rs`** (new, with `pub mod cells` in `lib.rs`): the `Cells` trait, through
  which the engine reads and writes cells. The engine reached into the model's cell store
  itself (`Sheet::cells`, `Sheet::spill`, `Sheet::spill_ranges`), so a host whose own workbook
  holds the cells (xljs and RAS keep them in umya-spreadsheet) copied every cell into the model
  and every result back. The direction (item 76 of RAS's roadmap) is that the host's workbook owns
  the cells and the engine keeps only what it can work out again (parsed formulas, the dependency
  graph); this is the boundary for it, with no change of behaviour. The trait covers cells only:
  the value, formula (`FormulaData`: tree, text, legacy array range) and Python result of a stored
  cell, walks of a range and of a sheet in row order (visitors that are lent a `CellView` for the
  call, so a host need not store `Value`s), the used range, the spilled values and spill areas,
  and the writes of a calculation (a result, a spill laid out or removed, a formula replaced by
  its legacy reading). What is not a cell (sheets, names, tables, merged cells, hidden rows,
  formats, settings) is asked through `Outline`, its supertrait (below). `Workbook` implements the
  trait at the end of the file, which is the only code of `calc` and `xlsx-formulas` (tests aside)
  that touches the three fields. The entry points keep their signatures and have a variant for
  any `Cells` beside them: `Calc::rebuild_in`, `recalc_all_in`, `cells_changed_in`,
  `recalc::evaluate_in`, `evaluate_expr_in`, and `apply_legacy_in` of `xlsx-formulas` (which now
  depends on `gridcraft-calc` for the trait). Changed for it: `calc/src/recalc.rs` (the graph is
  built, the dirty set found and the results written through the trait; `spill_is_blocked` walks
  the range instead of looking up each cell), `recalc/pass_host.rs` (`PassHost` is generic over
  the cells; `spills_as_before` and the range reads walk them; `stored_spill_in` moved into the
  `Workbook` implementation), `eval.rs` (`Host::book`, the cells the evaluator reads apart from
  values; the default `spill_range` and `used_range` and the formula of a computed criterion go
  through it), `eval/call.rs` (ISFORMULA, FORMULATEXT),
  `eval/reference_fns.rs` (SUBTOTAL's nested SUBTOTALs) and `xlsx-formulas/src/array_formula.rs`
  (`apply_legacy`; `legacy_expr` split off `legacy`). `calc/src/cells_tests.rs` (new) runs the
  same calculations on a `Workbook` and on a second implementation with the cells in hash maps.
- **`calc/src/outline.rs`** (new, with `pub mod outline` in `lib.rs`): the `Outline` trait, through
  which the engine reads what is not a cell, so that a host needs no `gridcraft_model::Workbook`
  at all (RAS answers from its umya-spreadsheet workbook). It is object safe and has one method
  for each question the engine asks, none of which gives out a `Workbook`, a `Sheet` or the
  styles: the sheets (`sheet_count`, `sheet_index`, `sheet_name`), `date_system`, `calc_settings`,
  a defined name as a sheet sees it (`name`), a table by name or by a cell in it (`table`,
  `table_at`, `in_table`), `merged_in`, `row_hidden` and `row_filtered` (SUBTOTAL and AGGREGATE,
  once for each row), `column_width`, `sheet_protected`, the format of a cell (`number_format`,
  `cell_locked`, `formula_hidden`: precision as displayed, `CELL("format")` and
  `CELL("protect")`, FORMULATEXT of a hidden formula), `source_path` and `phonetic`. The model's
  value types (`Table`, `DefinedName`, `CalcSettings`, `PhoneticString`) are still what some
  answers come in, as plain data (`Cow`: borrowed from a `Workbook`, built for the call by another
  host). `Workbook` implements it at the end of the file with the answers the engine read from it
  before. `Cells: Outline`, and `Cells::outline() -> &Workbook` is gone; a sheet that does not
  exist is one whose number is not below `sheet_count()`. `eval::Host::workbook() -> &Workbook`
  is gone too: a host gives `Host::book() -> &dyn Cells` (it was optional), and
  `Host::outline() -> &dyn Outline` is that unless the host overrides it. What took a `&Workbook`
  only to read these takes a `&dyn Outline` (a `&Workbook` still passes): `eval::precedents`,
  `DisplayedPrecision::round` and `round_value` (which now remembers the parsed formats by their
  code, not by the style's number), and `save_as` and `legacy_reading` of `xlsx-formulas`
  (`array_formula.rs`: `export`, `legacy`, `legacy_expr`, `Legacy::wb`). Changed for it besides:
  `eval.rs` (names, tables, structured references, sheet names), `eval/call.rs` (FORMULATEXT,
  SHEET, SHEETS), `eval/reference_fns.rs` (CELL, PHONETIC, SUBTOTAL's hidden rows), `recalc.rs`
  and `recalc/pass_host.rs` (`PassHost` has no `wb` field; what blocks a spill is asked with
  `merged_in` and `in_table`). The second implementation of `cells_tests.rs` holds no `Workbook`:
  its story has names, a filtered table, merged cells, hidden rows, formats, a protected sheet
  and precision as displayed, and must show what the `Workbook` shows.

- **Formulas of one shape share a tree** (item 79 of RAS's roadmap). A column filled down holds
  one formula per row, each with a tree of its own that differs from the next only in the rows of
  its relative references. `formula/src/shape.rs` (new, with `pub mod shape` and
  `pub use shape::Shift` in `lib.rs`): `Shift` (rows and columns), `shape::same` and `shape::hash`
  (two trees at two cells read the same in R1C1), `shape::range` and `shape::moved` (a reference,
  a tree, moved by a shift). `model/src/shapes.rs` (new, with `pub mod shapes` and
  `pub use shapes::Shapes` in `lib.rs`): `Shapes::share(&mut formula, at)` gives a formula the
  tree of an earlier formula of its shape, with the shift from that formula's cell to this one
  (`Formula::shift` in `model/src/cell.rs`, not saved). `Formula::expr`, `expr_arc` and
  `with_expr` still answer the formula's own tree (a moved copy when it is shared), so what reads
  them is untouched; `Formula::shared` answers the tree as held and the shift, and the engine
  reads that (`FormulaData::shared` in `calc/src/cells.rs`): `Evaluator::shift` moves each
  reference of the tree as it is resolved (`reference_areas` in `eval.rs`), `precedents_shifted`
  in `eval/special.rs` does the same for the graph, and the pass hands each formula its shift
  (`PassHost::with_shifts`). Trees that are not the formula's are read as written: a defined
  name, the text INDIRECT parses, a computed criterion (`Evaluator::eval_unshifted`); a LAMBDA
  keeps the shift of the formula that wrote it (`Lambda::shift`). A host that never calls
  `Shapes::share` sees no difference. `calc/src/shape_tests.rs` (new) calculates each workbook
  with and without sharing, edits it, and compares every cell.
- **Blocks kept for one calculation** (item 79 of RAS's roadmap). A function is given a range
  as an array of its values, which the engine built for every formula: 300 VLOOKUPs into a table
  of 60,000 rows copied the table 300 times, copied its key column and compared the keys one by
  one; SUMIFS and MATCH copied their columns for every formula.
  `calc/src/recalc/blocks.rs` (new, with `mod blocks` in `recalc.rs`): a pass keeps the array of a
  range from its second read on (`Host::block` in `eval.rs`, which `Evaluator::area_read` asks
  before `range_values`; `PassHost::block` in `recalc/pass_host.rs`). The values of the cells
  can't change during a pass, so nothing is invalidated but for the cases the file lists (nothing
  is kept during iterative calculation, of a range with spilled values, or of a read that met a
  circular reference or was abandoned; an array that spills later drops the blocks it reaches).
  Ranges under 32 cells and ranges read once are read as before, so a formula per row that reads
  its own cells keeps nothing; the kept blocks hold 4 million cells at most.
  `functions/src/block.rs` (new, with `mod block` and `pub use block::Block` in `lib.rs`): the
  kept array with what the functions make of it at first use. `Arg::block` (new field; `Arg::kept`)
  carries it beside the value, which `eval/call.rs` (`builtin`) and `eval/reference_fns.rs`
  (`xlookup`) fill in. `functions/src/lookup.rs`: the searches read their entries in place (`Hay`,
  a column or a row of the array; the key column of a table and the vector of MATCH were copied at
  every call), and an exact search (VLOOKUP, HLOOKUP, MATCH, XLOOKUP, XMATCH; not with wildcards)
  asks the block's index of the line (`Exact`: first and last position of each number, text
  without regard to case, and logical), then compares the entry it names as the scan does.
  `functions/src/math/criteria.rs` (`keep_matching`): COUNTIF, COUNTIFS, SUMIF, SUMIFS, AVERAGEIF,
  AVERAGEIFS, MAXIFS and MINIFS test a kept range in its typed form (`Typed`: a copyable slot for
  each value, text as its number among the block's distinct texts, so `Criterion::matches` runs
  once for each distinct text, not for each cell). No result changes: `calc/src/block_tests.rs`
  (new) calculates each case with the blocks and with nothing kept and compares every cell; its
  ignored test `timings` measures (60,000 rows, release build, before → after: 300 VLOOKUPs 3,667
  → 62 ms, 300 INDEX/MATCH 2,094 → 41 ms, 300 XLOOKUPs 2,114 → 37 ms, 100 SUMIFS of two criteria
  2,401 → 79 ms, 300 VLOOKUPs into a table with three columns of formulas 9,227 → 220 ms).
  A range that moves or grows with the row of its formula (`VLOOKUP(A2,D2:F5000,3,0)` filled down
  without `$`, `COUNTIF($B$2:B2,B2)`) is another range in every formula, so none is read twice:
  2,000 such VLOOKUPs into 60,000 rows took 20 s and 60,000 growing COUNTIFs 333 s. For the
  arguments `gridcraft_functions::reads_window` names (the table of VLOOKUP, HLOOKUP, MATCH and
  XMATCH; the ranges of COUNTIF(S), SUMIF(S), AVERAGEIF(S), MAXIFS and MINIFS) the pass keeps the
  columns of such ranges from the top of the sheet to its last used row as one block, a cover,
  from the second range read in them (`Host::window`, `Evaluator::area_window`,
  `PassHost::window`, the covers in `recalc/blocks.rs`), and the argument is a `Window` of it
  (`Arg::window`: rows of the block; `value` is empty and no array is built). Those functions
  read their ranges through `Table` (`functions/src/block.rs`), which is an array or a window;
  the index of a column lists every position of a key, so the first one inside a window is
  found by bisection. A cover is made only of columns that hold constants alone and no spilled
  value (it reads rows the formula did not name, and must calculate nothing for them); other
  columns are read as before.

`NOW()` and `TODAY()` need no change: xljs gives the engine the local time (`Calc::fixed_now`).
Iterative calculation needs none either: xljs sets `Workbook::calc` from the workbook's `calcPr`.

## Building and testing

The crates are members of xljs's workspace. `cargo test --lib` tests xljs only; the crates' own
tests run with

    cargo test -p gridcraft-core -p gridcraft-formula -p gridcraft-functions -p gridcraft-numfmt \
               -p gridcraft-model -p gridcraft-calc -p gridcraft-xlsx-formulas

The engine recurses deeply and measures its stack use, so xljs's `Cargo.toml` optimizes these
crates in debug builds too (as GridCraft's own profile does); without that some of their tests
overflow the stack.

## Updating

1. Check out the new GridCraft commit and copy `crates/{core,formula,functions,numfmt,model,calc}/src`
   over the directories here, and `crates/xlsx/src/{array_formula,fmla}.rs` over
   `xlsx-formulas/src/`.
2. Put the changes above back (search the old tree for `xljs:`; `core/src/kanji.rs`,
   `model/src/math.rs`, `functions/src/text/japanese.rs`, `calc/src/cells.rs`,
   `calc/src/outline.rs`, `calc/src/cells_tests.rs`, `calc/src/recalc/blocks.rs`, `calc/src/block_tests.rs`, `calc/src/shape_tests.rs`,
   `formula/src/shape.rs`, `model/src/shapes.rs`,
   `functions/src/block.rs` and `xlsx-formulas/src/lib.rs` are whole files of xljs), and cut the list of prefixed functions out of `crates/xlsx/src/tables.rs` again.
3. Compare the dependencies in GridCraft's manifests with the ones here.
4. Run the tests above and `cargo test --lib xlsx_calc`, and note the new commit at the top.
