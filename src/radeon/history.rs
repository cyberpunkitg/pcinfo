//! Play times AMD Software has recorded: `RGStats.db` (SQLite, every start and end of a
//! game), `gmdb.blb` (JSON, its game list) and `GExDb.blb` (JSON, graphics profiles) in `%LOCALAPPDATA%\AMD\CN`. They are AMD's
//! private files without a documented format, so anything unexpected in them only means
//! there is nothing to show. They are only read, from a copy.

use chrono::NaiveDateTime;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Played {
    pub title: String,
    /// Empty when AMD Software does not know it.
    pub path: String,
    /// Start and end (local time) of every stretch of play, oldest first, not overlapping.
    pub spans: Vec<(NaiveDateTime, NaiveDateTime)>,
    /// Total minutes by AMD Software's own count.
    pub total_min: i64,
    /// The game has its own graphics profile in AMD Software.
    pub amd_profile: bool,
}

// Windows' own SQLite (since Windows 10).
#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "C" {
    fn sqlite3_open_v2(file: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, len: c_int, stmt: *mut *mut c_void, tail: *mut *const c_char) -> c_int;
    fn sqlite3_step(stmt: *mut c_void) -> c_int;
    fn sqlite3_column_text(stmt: *mut c_void, col: c_int) -> *const c_char;
    fn sqlite3_finalize(stmt: *mut c_void) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
}

/// The rows of a query as text (NULL = "").
fn query(file: &Path, sql: &str, columns: i32) -> Option<Vec<Vec<String>>> {
    const READONLY: c_int = 1;
    const ROW: c_int = 100;
    let file = CString::new(file.to_str()?).ok()?;
    let sql = CString::new(sql).ok()?;
    unsafe {
        let mut db = std::ptr::null_mut();
        let mut out = None;
        if sqlite3_open_v2(file.as_ptr(), &mut db, READONLY, std::ptr::null()) == 0 {
            let mut st = std::ptr::null_mut();
            if sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut st, std::ptr::null_mut()) == 0 {
                let mut rows = Vec::new();
                while sqlite3_step(st) == ROW {
                    rows.push(
                        (0..columns)
                            .map(|c| {
                                let p = sqlite3_column_text(st, c);
                                if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                            })
                            .collect(),
                    );
                }
                out = Some(rows);
            }
            sqlite3_finalize(st);
        }
        sqlite3_close(db);
        out
    }
}

/// "2026-12-13T01:56:17.372" and "2026-12-13 01:56:17".
fn time(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&s.replace('T', " "), "%Y-%m-%d %H:%M:%S%.f").ok()
}

/// Several processes of one program run at the same time: that time counts once. Stretches
/// less than a minute apart are one.
fn merge(mut spans: Vec<(NaiveDateTime, NaiveDateTime)>) -> Vec<(NaiveDateTime, NaiveDateTime)> {
    spans.retain(|(a, b)| b > a);
    spans.sort();
    let mut out: Vec<(NaiveDateTime, NaiveDateTime)> = Vec::new();
    for (a, b) in spans {
        match out.last_mut() {
            Some(l) if a <= l.1 + chrono::Duration::seconds(60) => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

pub fn minutes(spans: &[(NaiveDateTime, NaiveDateTime)]) -> i64 {
    spans.iter().map(|(a, b)| (*b - *a).num_seconds()).sum::<i64>() / 60
}

fn folder() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("AMD").join("CN"))
}

pub fn read() -> Vec<Played> {
    let Some(dir) = folder() else { return Vec::new() };
    // AMD Software keeps the file open and writes to it: work on a copy.
    let copy = std::env::temp_dir().join(format!("pcinfo-games-{}.db", std::process::id()));
    let rows = std::fs::copy(dir.join("RGStats.db"), &copy).ok().and_then(|_| {
        query(&copy, "SELECT g.GameID, g.Title, g.ExePath, g.PlayTotal, s.Start, s.End FROM InstalledGames g LEFT JOIN GameSessions s ON s.GameID = g.GameID", 6)
    });
    let _ = std::fs::remove_file(&copy);
    let text = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    combine(rows.unwrap_or_default(), &text("gmdb.blb"), &text("GExDb.blb"))
}

fn combine(rows: Vec<Vec<String>>, list: &str, profiles: &str) -> Vec<Played> {
    let mut order: Vec<String> = Vec::new();
    let mut games: HashMap<String, Played> = HashMap::new();
    for r in rows {
        let [id, title, path, total, start, end] = r.as_slice() else { continue };
        let g = games.entry(id.clone()).or_insert_with(|| {
            order.push(id.clone());
            Played { title: title.clone(), path: path.clone(), total_min: total.parse().unwrap_or(0), ..Default::default() }
        });
        g.spans.extend(time(start).zip(time(end)));
    }
    let mut out: Vec<Played> = order.iter().filter_map(|id| games.remove(id)).collect();
    let json = |t: &str| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).unwrap_or_default();
    let (list, profiles) = (json(list), json(profiles));
    for g in list["games"].as_array().into_iter().flatten() {
        let text = |k: &str| g[k].as_str().unwrap_or_default();
        let (title, path) = (text("title"), text("exe_path"));
        let same = |p: &&mut Played| if path.is_empty() || p.path.is_empty() { p.title == title } else { p.path.eq_ignore_ascii_case(path) };
        let Some(p) = out.iter_mut().find(same) else { continue };
        if p.title.is_empty() {
            p.title = title.into();
        }
        if p.path.is_empty() {
            p.path = path.into();
        }
        p.total_min = p.total_min.max(g["total_played_mins"].as_i64().unwrap_or(0));
        p.amd_profile = text("profileEnabled") == "TRUE" && !text("guid").is_empty() && profiles.get(text("guid")).is_some();
    }
    for p in &mut out {
        p.spans = merge(std::mem::take(&mut p.spans));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_processes_count_once() {
        let row = |id: &str, title: &str, path: &str, a: &str, b: &str| [id, title, path, "7", a, b].map(String::from).to_vec();
        let rows = vec![
            row("1", "", "C:\\G\\g.exe", "2026-12-01T20:00:00.5", "2026-12-01 21:00:00"),
            row("1", "", "C:\\G\\g.exe", "2026-12-01T20:30:00.0", "2026-12-01 21:30:00"),
            row("1", "", "C:\\G\\g.exe", "2026-12-02T20:00:00.0", "2026-12-02 20:10:00"),
            row("2", "Never played", "", "", ""),
            vec!["broken".into()],
        ];
        let list = r#"{"games":[{"title":"Game","exe_path":"c:\\g\\G.exe","total_played_mins":90,"guid":"{1}","profileEnabled":"TRUE"},{"title":"Other"}]}"#;
        let g = combine(rows, list, r#"{"{1}":[]}"#);
        assert_eq!(g.len(), 2);
        assert_eq!((g[0].title.as_str(), g[0].spans.len(), minutes(&g[0].spans), g[0].total_min, g[0].amd_profile), ("Game", 2, 99, 90, true));
        assert!(g[1].spans.is_empty() && !g[1].amd_profile);
        assert!(combine(Vec::new(), "not json", "").is_empty());
    }

    #[test]
    #[ignore = "needs AMD Software"]
    fn hw_read() {
        for p in read() {
            println!("{:40} {:4} min ({:4}) {} sessions, profile {}", p.title, minutes(&p.spans), p.total_min, p.spans.len(), p.amd_profile);
        }
    }
}
