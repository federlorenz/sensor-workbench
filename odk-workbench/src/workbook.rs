//! The Excel file a form was written in (its XLSForm), read to show as it
//! is: every sheet, `survey`, `choices`, `settings` and any other.
use crate::form::cell_text;
use anyhow::{Context, Result};
use calamine::Reader;
use std::{fmt, io::Cursor, sync::Arc};

/// An Excel file, `.xlsx` or `.xls`.
#[derive(Clone, PartialEq)]
pub struct Workbook(Arc<Vec<u8>>);

/// A sheet's cells, as text: no blank rows or columns after the last used.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub name: String,
    /// The first row, which names the columns of an XLSForm's sheets.
    pub headers: Vec<String>,
    /// The other rows, each as long as `headers`, with its number in Excel.
    pub rows: Vec<(usize, Vec<String>)>,
}

impl fmt::Debug for Workbook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Workbook({} bytes)", self.0.len())
    }
}

impl Workbook {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(Arc::new(bytes))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    /// The extension of its format.
    pub fn extension(&self) -> &'static str {
        // An .xlsx is a ZIP file.
        if self.0.starts_with(b"PK") {
            "xlsx"
        } else {
            "xls"
        }
    }

    /// Its sheets, in order.
    pub fn sheets(&self) -> Result<Vec<Sheet>> {
        let mut workbook = calamine::open_workbook_auto_from_rs(Cursor::new(self.bytes()))
            .context("The form's file is not an Excel file")?;
        workbook
            .sheet_names()
            .into_iter()
            .map(|name| {
                let range = workbook
                    .worksheet_range(&name)
                    .with_context(|| format!("Reading the sheet {name}"))?;
                // The range starts at the first cell used, not at A1.
                let (top, left) = range.start().unwrap_or((0, 0));
                let mut rows: Vec<(usize, Vec<String>)> = range
                    .rows()
                    .enumerate()
                    .map(|(index, row)| {
                        let blank = std::iter::repeat_n(String::new(), left as usize);
                        let cells = blank.chain(row.iter().map(cell_text)).collect();
                        (top as usize + index + 1, cells)
                    })
                    .collect();
                let used = |cells: &Vec<String>| {
                    cells
                        .iter()
                        .rposition(|cell| !cell.trim().is_empty())
                        .map_or(0, |last| last + 1)
                };
                while rows.last().is_some_and(|(_, cells)| used(cells) == 0) {
                    rows.pop();
                }
                let width = rows.iter().map(|(_, cells)| used(cells)).max().unwrap_or(0);
                for (_, cells) in &mut rows {
                    cells.truncate(width);
                }
                let headers = match rows.first() {
                    Some((1, _)) => rows.remove(0).1,
                    _ => vec![String::new(); width],
                };
                Ok(Sheet {
                    name,
                    headers,
                    rows,
                })
            })
            .collect()
    }
}
