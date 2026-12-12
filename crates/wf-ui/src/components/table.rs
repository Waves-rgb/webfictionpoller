//! The plain table for the later admin screens: rules, not boxes — a 3px
//! rule under the header, 1px rules between rows, numbers right-aligned and
//! tabular.

use maud::{Markup, Render, html};

/// One cell. `numeric` right-aligns and keeps tabular numerals.
#[derive(Debug, Clone)]
pub struct TableCell {
    pub text: String,
    pub numeric: bool,
}

impl TableCell {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            numeric: false,
        }
    }

    #[must_use]
    pub fn numeric(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            numeric: true,
        }
    }
}

/// A plain data table.
#[derive(Debug, Clone)]
pub struct DataTable {
    pub caption: String,
    pub columns: Vec<String>,
    /// Per-column numeric alignment flag.
    pub numeric: Vec<bool>,
    pub rows: Vec<Vec<TableCell>>,
}

impl DataTable {
    #[must_use]
    pub fn new(caption: &str, columns: &[&str]) -> Self {
        Self {
            caption: caption.to_string(),
            columns: columns.iter().map(|c| (*c).to_string()).collect(),
            numeric: vec![false; columns.len()],
            rows: Vec::new(),
        }
    }

    /// Marks column `i` as numeric.
    #[must_use]
    pub fn numeric_column(mut self, i: usize) -> Self {
        if let Some(flag) = self.numeric.get_mut(i) {
            *flag = true;
        }
        self
    }

    /// Appends a row (cell count is the caller's contract).
    #[must_use]
    pub fn row(mut self, cells: Vec<TableCell>) -> Self {
        self.rows.push(cells);
        self
    }
}

impl Render for DataTable {
    fn render(&self) -> Markup {
        html! {
            div.table-wrap {
                table.table {
                    caption {
                        (self.caption)
                    }
                    thead {
                        tr {
                            @for (i, col) in self.columns.iter().enumerate() {
                                th scope="col" class=[self.numeric.get(i).copied().unwrap_or(false).then_some("num")] {
                                    (col)
                                }
                            }
                        }
                    }
                    tbody {
                        @for row in &self.rows {
                            tr {
                                @for cell in row {
                                    td class=[cell.numeric.then_some("num")] {
                                        (cell.text)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_structure_and_alignment() {
        let html = DataTable::new("Sources", &["Source", "Works", "Failures"])
            .numeric_column(1)
            .numeric_column(2)
            .row(vec![
                TableCell::text("Royal Road"),
                TableCell::numeric(214.to_string()),
                TableCell::numeric(3.to_string()),
            ])
            .render()
            .into_string();
        assert!(html.contains("<caption>Sources</caption>"));
        assert!(html.contains("scope=\"col\""));
        assert!(html.contains("class=\"num\""));
        assert!(html.contains(">Royal Road<"));
        assert!(html.contains("table-wrap"));
    }
}
