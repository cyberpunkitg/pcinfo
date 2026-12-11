//! Comparing driver / BIOS version strings and turning the makers' date formats into YYYY-MM-DD.

use std::cmp::Ordering;

use chrono::NaiveDate;

/// Splits a version string into its numeric components.
///
/// Trims whitespace, drops one leading `v`/`V`, keeps the leading run of digits
/// and dots, and parses each dot-separated part as `u64`. Returns `None` when
/// nothing numeric is left or a part overflows.
fn parts(s: &str) -> Option<Vec<u64>> {
    let s = s.trim();
    let s = s.strip_prefix(['v', 'V']).unwrap_or(s);
    let prefix: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let nums: Vec<u64> = prefix
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()?;
    if nums.is_empty() {
        None
    } else {
        Some(nums)
    }
}

/// Compares two version strings component by component, numerically.
///
/// A missing trailing component counts as `0`, so `"26.11"` equals `"26.11.0"`.
/// Returns `None` when either side has no numeric components (e.g. `"F12"`).
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let x = parts(a)?;
    let y = parts(b)?;
    for i in 0..x.len().max(y.len()) {
        let l = x.get(i).copied().unwrap_or(0);
        let r = y.get(i).copied().unwrap_or(0);
        match l.cmp(&r) {
            Ordering::Equal => continue,
            ord => return Some(ord),
        }
    }
    Some(Ordering::Equal)
}

/// Normalises a maker's date string to `YYYY-MM-DD`.
///
/// Accepts `YYYY/MM/DD`, `YYYY-MM-DD` (possibly with a trailing time part),
/// `MM/DD/YYYY` and `Tue Dec 01, 2026`; returns `None` for anything else.
pub fn iso_date(s: &str) -> Option<String> {
    let s = s.trim();
    for fmt in ["%Y/%m/%d", "%Y-%m-%d", "%m/%d/%Y", "%a %b %d, %Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, fmt) {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    if s.chars().count() > 10 {
        let head: String = s.chars().take(10).collect();
        if let Ok(d) = NaiveDate::parse_from_str(&head, "%Y-%m-%d") {
            return Some(d.format("%Y-%m-%d").to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;

    #[test]
    fn compare_examples() {
        assert_eq!(compare("26.11.2", "26.11.2"), Some(Equal));
        assert_eq!(compare("26.11.1", "26.11.2"), Some(Less));
        assert_eq!(compare("566.14", "621.47"), Some(Less));
        assert_eq!(compare("2604", "2503"), Some(Greater));
        assert_eq!(compare("v1.2", "1.10"), Some(Less));
        assert_eq!(
            compare("26.20.29.02-261116a-206168C-AMD", "26.20.29.2"),
            Some(Equal)
        );
        assert_eq!(compare("F12", "F13"), None);
        assert_eq!(compare("", "1"), None);
    }

    #[test]
    fn compare_missing_component_is_zero() {
        assert_eq!(compare("26.11", "26.11.0"), Some(Equal));
    }

    #[test]
    fn iso_date_examples() {
        assert_eq!(iso_date("2026/11/26").as_deref(), Some("2026-11-26"));
        assert_eq!(iso_date("11/18/2026").as_deref(), Some("2026-11-18"));
        assert_eq!(iso_date("Tue Dec 01, 2026").as_deref(), Some("2026-12-01"));
        assert_eq!(iso_date("2026-11-22T00:00:00").as_deref(), Some("2026-11-22"));
        assert_eq!(iso_date("yesterday"), None);
    }
}
