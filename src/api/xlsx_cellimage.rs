//! Pictures placed in cells (Excel's "Place in Cell"). Excel keeps them as
//! rich values: the cell is an error (`t="e"`, `#VALUE!`) with a value
//! metadata index (`vm`), metadata.xml maps it to a rich value
//! (xl/richData/rdrichvalue.xml), whose structure
//! (rdrichvaluestructure.xml) names the key `_rvRel:LocalImageIdentifier`,
//! an index into richValueRel.xml, whose relationship is the picture in
//! xl/media. Formulas that refer to such a cell (`=B2`) show the picture
//! too; Excel saves them with a `vm` of their own.
//!
//! spreadsheet-core keeps the `vm` of the cells and the rich values as they
//! were read, and reads the pictures of them (`Workbook::cell_pictures`,
//! `Workbook::rich_value_of`).

use umya_spreadsheet::Workbook;

/// A picture of the workbook placed in cells.
#[derive(Debug, Clone, PartialEq)]
pub struct CellImage {
    /// The media type, None when a browser cannot show it (EMF/WMF) or the
    /// picture is not in the file (IMAGE of a web address).
    pub mime: Option<&'static str>,
    pub data: Vec<u8>,
    /// The alternative text.
    pub alt: String,
}

/// The pictures in the cells of a workbook, as read when it was opened.
#[derive(Debug, Clone, Default)]
pub struct CellImages {
    pub images: Vec<CellImage>,
    /// The picture (index in images) of each rich value.
    rich: Vec<Option<usize>>,
}

impl CellImages {
    /// The picture placed in a cell: its value metadata refers to one, and
    /// the cell still is the error that stands for it (a value or a formula
    /// a script writes takes the metadata off, Book::cell_mut).
    pub fn of(&self, wb: &Workbook, cell: &umya_spreadsheet::Cell) -> Option<usize> {
        if !matches!(cell.raw_value(), umya_spreadsheet::CellRawValue::Error(_)) {
            return None;
        }
        self.rich.get(wb.rich_value_of(cell)?).copied().flatten()
    }

    /// The pictures of the workbook, one for each part (cells that show the
    /// same picture share it).
    pub fn collect(wb: &Workbook) -> CellImages {
        let mut out = CellImages::default();
        let mut by_part: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for p in wb.cell_pictures() {
            let Some(p) = p else {
                out.rich.push(None);
                continue;
            };
            if p.name.is_empty() {
                // IMAGE("https://..."): the picture is not in the file.
                out.images.push(CellImage { mime: None, data: Vec::new(), alt: p.alt });
                out.rich.push(Some(out.images.len() - 1));
                continue;
            }
            let i = *by_part.entry(p.name.clone()).or_insert_with(|| {
                let mime = if p.data.is_empty() { None } else { image_mime(&p.name) };
                out.images.push(CellImage { mime, data: p.data, alt: p.alt });
                out.images.len() - 1
            });
            out.rich.push(Some(i));
        }
        out
    }
}

/// The type of a picture by the extension of its name; None for those
/// browsers cannot show (EMF, WMF).
pub(super) fn image_mime(part: &str) -> Option<&'static str> {
    Some(match part.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{Cursor, Read};

    use crate::api::xlsx::{Book, open_bytes};

    fn book() -> (Vec<u8>, Book) {
        let data = std::fs::read(crate::testutil::repo_path("testdata/xlsx/cellimages.xlsx")).unwrap();
        let b = open_bytes(&data, String::new()).unwrap();
        (data, b)
    }

    fn parts(data: &[u8]) -> HashMap<String, Vec<u8>> {
        let mut zr = zip::ZipArchive::new(Cursor::new(data)).unwrap();
        (0..zr.len())
            .map(|i| {
                let mut f = zr.by_index(i).unwrap();
                let mut v = Vec::new();
                f.read_to_end(&mut v).unwrap();
                (f.name().to_string(), v)
            })
            .collect()
    }

    fn picture(b: &Book, sheet: &str, at: (u32, u32)) -> Option<usize> {
        b.cell_images.of(&b.wb, b.sheet(sheet).unwrap().cell(at)?)
    }

    #[test]
    fn pictures_by_the_value_metadata_of_the_cells() {
        let (_, mut b) = book();
        assert_eq!(b.cell_images.images.len(), 3);
        assert_eq!(picture(&b, "商品", (2, 2)), Some(0));
        assert_eq!(picture(&b, "商品", (2, 4)), Some(2));
        assert_eq!(picture(&b, "商品", (1, 2)), None);
        assert_eq!(picture(&b, "参照", (1, 2)), Some(1));
        // They go with their cells.
        crate::api::xlsx_edit::edit_lines(&mut b, "商品", crate::api::xlsx_edit::Lines { columns: false, at: 3, count: 2, insert: true }).unwrap();
        assert_eq!(picture(&b, "商品", (2, 2)), Some(0));
        assert_eq!(picture(&b, "商品", (2, 3)), None);
        assert_eq!(picture(&b, "商品", (2, 5)), Some(1));
        assert_eq!(picture(&b, "商品", (2, 6)), Some(2));
        // A value a script writes takes the picture off, an error too.
        b.cell_mut("商品", 2, 5).unwrap().set_value_string("x");
        b.cell_mut("商品", 2, 6).unwrap().set_error("#N/A");
        assert_eq!(picture(&b, "商品", (2, 5)), None);
        assert_eq!(picture(&b, "商品", (2, 6)), None);
    }

    #[test]
    fn saved_with_the_workbook() {
        let (data, mut b) = book();
        let (before, after) = (parts(&data), parts(&b.to_bytes().unwrap()));
        for name in before.keys().filter(|n| n.starts_with("xl/richData/") || n.starts_with("xl/media/")) {
            if name.ends_with(".rels") {
                assert!(after.contains_key(name), "{name}");
            } else {
                assert_eq!(after.get(name), before.get(name), "{name}");
            }
        }
        let text = |name: &str| String::from_utf8_lossy(&after[name]).into_owned();
        assert!(text("xl/worksheets/sheet1.xml").contains(r#"<c r="B2" t="e" vm="1"><v>#VALUE!</v></c>"#));
        assert!(text("xl/metadata.xml").contains(r#"<valueMetadata count="3">"#));
        assert!(text("xl/_rels/workbook.xml.rels").contains("richData/rdrichvalue.xml"));
        assert!(text("[Content_Types].xml").contains("/xl/richData/richValueRel.xml"));
        // Read again, the cells show what they did.
        let again = open_bytes(&b.to_bytes().unwrap(), String::new()).unwrap();
        assert_eq!(again.cell_images.images, b.cell_images.images);
        for (sheet, at) in [("商品", (2, 2)), ("商品", (4, 2)), ("商品", (2, 3)), ("商品", (2, 4)), ("参照", (1, 2)), ("参照", (2, 2))] {
            assert_eq!(picture(&again, sheet, at), picture(&b, sheet, at), "{sheet} {at:?}");
        }

        // With no picture left in a cell, the rich values are not written.
        for (sheet, col, row) in [("商品", 2, 2), ("商品", 2, 3), ("商品", 2, 4), ("商品", 4, 2), ("商品", 4, 3), ("参照", 1, 2)] {
            b.cell_mut(sheet, col, row).unwrap().cell_value_mut().set_blank();
        }
        let after = parts(&b.to_bytes().unwrap());
        assert!(!after.keys().any(|n| n.starts_with("xl/richData/") || n.starts_with("xl/media/") || n == "xl/metadata.xml"), "{:?}", after.keys());
    }
}
