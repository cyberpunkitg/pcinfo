//! Shared data model for every information tab.
//!
//! All collectors produce a tree of [`Section`]s made of key/value [`Row`]s.
//! One model for every tab keeps the UI generic and makes global search and
//! report export (later stages) work over all of them the same way.

use serde::Serialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Level {
    #[default]
    Normal,
    Good,
    Warn,
    Bad,
}

#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub key: String,
    pub value: String,
    /// Plain-English explanation shown on hover / under the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub level: Level,
}

/// A table inside a section (event lists, process lists): one level per row, which
/// colours the row's second cell (the "what" column).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<TableRow>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct TableRow {
    pub cells: Vec<String>,
    pub level: Level,
}

impl Table {
    pub fn new(columns: &[&str]) -> Self {
        Table { columns: columns.iter().map(|c| c.to_string()).collect(), rows: Vec::new() }
    }
    pub fn row(&mut self, level: Level, cells: Vec<String>) {
        self.rows.push(TableRow { cells, level });
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Section {
    pub title: String,
    /// A note shown under the title, e.g. why some data is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub rows: Vec<Row>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<Table>,
    pub children: Vec<Section>,
    /// Start collapsed in the UI (e.g. partitions, whose title already says the essentials).
    #[serde(skip)]
    pub collapsed: bool,
}

impl Section {
    pub fn new(title: impl Into<String>) -> Self {
        Self { title: title.into(), ..Default::default() }
    }

    /// Adds a row; empty values are skipped so missing data never shows as blank lines.
    pub fn kv(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.kv_level(key, value, Level::Normal, None)
    }

    pub fn kv_opt(&mut self, key: impl Into<String>, value: Option<impl Into<String>>) -> &mut Self {
        if let Some(v) = value {
            self.kv(key, v);
        }
        self
    }

    pub fn kv_level(
        &mut self,
        key: impl Into<String>,
        value: impl Into<String>,
        level: Level,
        hint: Option<String>,
    ) -> &mut Self {
        let value = value.into();
        if !value.trim().is_empty() {
            self.rows.push(Row { key: key.into(), value, hint, level });
        }
        self
    }

    pub fn note(&mut self, note: impl Into<String>) -> &mut Self {
        let note = note.into();
        self.note = Some(match self.note.take() {
            Some(old) => format!("{old}\n{note}"),
            None => note,
        });
        self
    }

    pub fn child(&mut self, s: Section) -> &mut Self {
        self.children.push(s);
        self
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.children.is_empty() && self.note.is_none() && self.table.as_ref().is_none_or(|t| t.rows.is_empty())
    }

    /// Returns a copy holding only rows that match `q` (case-insensitive) in key,
    /// value or section title; `None` when nothing matches.
    pub fn filtered(&self, q: &str) -> Option<Section> {
        if self.title.to_lowercase().contains(q) {
            return Some(self.clone());
        }
        let rows: Vec<Row> = self
            .rows
            .iter()
            .filter(|r| r.key.to_lowercase().contains(q) || r.value.to_lowercase().contains(q))
            .cloned()
            .collect();
        let table = self.table.as_ref().and_then(|t| {
            let rows: Vec<TableRow> = t.rows.iter().filter(|r| r.cells.iter().any(|c| c.to_lowercase().contains(q))).cloned().collect();
            (!rows.is_empty()).then(|| Table { columns: t.columns.clone(), rows })
        });
        let children: Vec<Section> = self.children.iter().filter_map(|c| c.filtered(q)).collect();
        if rows.is_empty() && children.is_empty() && table.is_none() {
            None
        } else {
            Some(Section { title: self.title.clone(), note: None, rows, table, children, collapsed: false })
        }
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers

pub fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.1} {}", UNITS[i]) }
}

/// Decimal units, the way drive makers label capacity (1 TB = 10^12 B).
pub fn fmt_bytes_dec(b: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else { format!("{v:.2} {}", UNITS[i]) }
}

pub fn fmt_duration(secs: u64) -> String {
    let d = secs / 86400;
    let h = secs % 86400 / 3600;
    let m = secs % 3600 / 60;
    if d > 0 { format!("{d} d {h} h {m} min") } else { format!("{h} h {m} min") }
}
