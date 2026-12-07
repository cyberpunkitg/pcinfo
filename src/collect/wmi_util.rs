//! Small helpers over the `wmi` crate's free-form query results.

use std::collections::HashMap;
use wmi::{Variant, WMIConnection};

pub type Obj = HashMap<String, Variant>;

pub fn connect(namespace: &str) -> Option<WMIConnection> {
    match WMIConnection::with_namespace_path(namespace) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("WMI connect {namespace}: {e}");
            None
        }
    }
}

/// Runs a query; errors (missing class, access denied) yield an empty list.
pub fn query(con: &WMIConnection, q: &str) -> Vec<Obj> {
    match con.raw_query::<Obj>(q) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("WMI query failed: {q}: {e}");
            Vec::new()
        }
    }
}

pub fn variant_to_string(v: &Variant) -> Option<String> {
    let s = match v {
        Variant::Empty | Variant::Null => return None,
        Variant::String(s) => s.trim().to_string(),
        Variant::I1(x) => x.to_string(),
        Variant::I2(x) => x.to_string(),
        Variant::I4(x) => x.to_string(),
        Variant::I8(x) => x.to_string(),
        Variant::R4(x) => x.to_string(),
        Variant::R8(x) => x.to_string(),
        Variant::Bool(x) => if *x { "Yes" } else { "No" }.to_string(),
        Variant::UI1(x) => x.to_string(),
        Variant::UI2(x) => x.to_string(),
        Variant::UI4(x) => x.to_string(),
        Variant::UI8(x) => x.to_string(),
        Variant::Array(a) => a.iter().filter_map(variant_to_string).collect::<Vec<_>>().join(", "),
        _ => return None,
    };
    if s.is_empty() { None } else { Some(s) }
}

pub fn s(o: &Obj, k: &str) -> Option<String> {
    o.get(k).and_then(variant_to_string)
}

pub fn u64v(o: &Obj, k: &str) -> Option<u64> {
    match o.get(k)? {
        Variant::I1(x) => u64::try_from(*x).ok(),
        Variant::I2(x) => u64::try_from(*x).ok(),
        Variant::I4(x) => u64::try_from(*x).ok(),
        Variant::I8(x) => u64::try_from(*x).ok(),
        Variant::UI1(x) => Some(*x as u64),
        Variant::UI2(x) => Some(*x as u64),
        Variant::UI4(x) => Some(*x as u64),
        Variant::UI8(x) => Some(*x),
        Variant::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn boolv(o: &Obj, k: &str) -> Option<bool> {
    match o.get(k)? {
        Variant::Bool(b) => Some(*b),
        _ => None,
    }
}

pub fn strings(o: &Obj, k: &str) -> Vec<String> {
    match o.get(k) {
        Some(Variant::Array(a)) => a.iter().filter_map(variant_to_string).collect(),
        Some(v) => variant_to_string(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// CIM datetime `yyyymmddHHMMSS.ffffff+UUU` → `yyyy-mm-dd`.
pub fn date(o: &Obj, k: &str) -> Option<String> {
    let v = s(o, k)?;
    if v.len() >= 8 && v[..8].chars().all(|c| c.is_ascii_digit()) {
        Some(format!("{}-{}-{}", &v[0..4], &v[4..6], &v[6..8]))
    } else {
        Some(v)
    }
}

/// CIM datetime → local `chrono` time (offset ignored: WMI gives local time).
pub fn datetime(o: &Obj, k: &str) -> Option<chrono::NaiveDateTime> {
    let v = s(o, k)?;
    chrono::NaiveDateTime::parse_from_str(v.get(..14)?, "%Y%m%d%H%M%S").ok()
}
