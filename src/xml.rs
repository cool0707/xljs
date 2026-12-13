//! The parts of a workbook that are read whole (the workbook, the styles,
//! drawings, charts, the rules of a sheet) are trees of umya-spreadsheet
//! (`tree::Tree`, in spreadsheet-core; RAS reads workbooks with them too),
//! read by local name (`Element`): elements nested deeper than 256 are left
//! out, `Tree::read` reads well-formed documents only and
//! `Tree::read_partial` what can be read. `Tree::read_subtree` reads an
//! element while the rest of a sheet is streamed (src/book), with the
//! types of quick-xml 0.41 (the version umya-spreadsheet uses).

pub(crate) use umya_spreadsheet::tree::{Element, Tree};

/// The top element of `xml` read as `Tree::read` reads it, for tests: the
/// tree is never dropped.
#[cfg(test)]
pub(crate) fn parse(xml: &[u8]) -> Option<Element<'static>> {
    let tree: &'static Tree = Box::leak(Box::new(Tree::read(xml)?));
    tree.top()
}
