//! NVIDIA GeForce drivers. UNOFFICIAL (beta): the web services behind NVIDIA's own driver
//! search page, not a documented API; they may change without notice.
//!
//! 1. `lookupValueSearch.aspx?TypeID=3` lists every product with its id (pfid): desktop and
//!    laptop chips are separate entries ("GeForce RTX 3050" / "GeForce RTX 3050 Laptop GPU").
//! 2. `AjaxDriverService.php?func=DriverManualLookup&pfid=..&osID=57&dch=1&upCRD=0` gives the
//!    newest Game Ready driver for it (osID 57 = Windows 10/11 64-bit, DCH package; without
//!    `upCRD=0` the service answers with the Studio driver).
//!
//! The installed version comes from Windows' driver version ("32.0.15.6247" = 562.47), so a
//! laptop's sleeping NVIDIA GPU is not woken for the check.

use super::{Kind, SystemInfo, UpdateItem, UpdateProvider, http, status_of, version};
use crate::hw::Vendor;

const PRODUCTS: &str = "https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID=3";
const FALLBACK_PAGE: &str = "https://www.nvidia.com/en-us/drivers/";

fn lookup_url(pfid: u32) -> String {
    format!("https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&pfid={pfid}&osID=57&dch=1&upCRD=0")
}

pub struct Nvidia;

impl UpdateProvider for Nvidia {
    fn name(&self) -> &'static str {
        "NVIDIA"
    }

    fn applies(&self, sys: &SystemInfo) -> bool {
        sys.gpus.iter().any(|g| g.vendor == Vendor::Nvidia)
    }

    fn check(&self, sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        let products = parse_products(&http::get_text(PRODUCTS)?)?;
        let mut out = Vec::new();
        for g in sys.gpus.iter().filter(|g| g.vendor == Vendor::Nvidia) {
            let component = format!("{} driver", g.name);
            let Some(pfid) = find_pfid(&products, &g.name) else {
                out.push(UpdateItem {
                    component,
                    kind: Kind::Driver,
                    current: g.release.clone(),
                    latest: None,
                    date: None,
                    severity: None,
                    url: Some(FALLBACK_PAGE.into()),
                    source: self.name().into(),
                    status: super::Status::Unknown,
                    note: Some("This GPU is not in NVIDIA's product list: look it up on the driver page.".into()),
                });
                continue;
            };
            let d = parse_driver(&http::get_json(&lookup_url(pfid))?)?;
            out.push(UpdateItem {
                status: status_of(g.release.as_deref(), Some(&d.version)),
                component,
                kind: Kind::Driver,
                current: g.release.clone(),
                latest: Some(d.version),
                date: d.date,
                severity: None,
                url: Some(d.page.unwrap_or_else(|| FALLBACK_PAGE.into())),
                source: self.name().into(),
                note: Some(d.name),
            });
        }
        Ok(out)
    }
}

/// (normalised name, pfid) of every product.
fn parse_products(xml: &str) -> Result<Vec<(String, u32)>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("unexpected product list from NVIDIA ({e})"))?;
    let list: Vec<(String, u32)> = doc
        .descendants()
        .filter(|n| n.has_tag_name("LookupValue"))
        .filter_map(|n| {
            let child = |tag: &str| n.children().find(|c| c.has_tag_name(tag)).and_then(|c| c.text());
            Some((normalise(child("Name")?), child("Value")?.trim().parse().ok()?))
        })
        .collect();
    if list.is_empty() { Err("NVIDIA's product list was empty".into()) } else { Ok(list) }
}

/// "NVIDIA GeForce RTX 3070" and "GeForce RTX 3070" are the same product.
fn normalise(name: &str) -> String {
    let lower = name.to_lowercase().replace(['®', '™'], "");
    let words: Vec<&str> = lower.split_whitespace().collect();
    let words = if words.first() == Some(&"nvidia") { &words[1..] } else { &words[..] };
    words.join(" ")
}

fn find_pfid(products: &[(String, u32)], gpu_name: &str) -> Option<u32> {
    let want = normalise(gpu_name);
    products.iter().find(|(n, _)| *n == want).map(|(_, id)| *id)
}

struct Driver {
    version: String,
    date: Option<String>,
    page: Option<String>,
    /// "GeForce Game Ready Driver".
    name: String,
}

fn parse_driver(v: &serde_json::Value) -> Result<Driver, String> {
    if v["Success"].as_str() != Some("1") {
        return Err("NVIDIA's driver service found no driver for this GPU".into());
    }
    let info = &v["IDS"][0]["downloadInfo"];
    let s = |k: &str| info[k].as_str().map(str::to_string).filter(|x| !x.is_empty());
    let version = s("Version").ok_or("NVIDIA's answer has no driver version")?;
    Ok(Driver {
        version,
        date: s("ReleaseDateTime").as_deref().and_then(version::iso_date),
        page: s("DetailsURL"),
        name: s("Name").map(|n| percent_decode(&n)).unwrap_or_else(|| "NVIDIA driver".into()),
    })
}

/// "GeForce%20Game%20Ready%20Driver" → "GeForce Game Ready Driver".
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRODUCTS_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?><LookupValueSearch><LookupValues><LookupValue ParentID="120"><Name>GeForce RTX 3070</Name><Value>933</Value></LookupValue><LookupValue ParentID="123"><Name>GeForce RTX 3050 Laptop GPU</Name><Value>963</Value></LookupValue><LookupValue ParentID="131"><Name>NVIDIA GeForce RTX 5070</Name><Value>1070</Value></LookupValue></LookupValues></LookupValueSearch>"#;

    #[test]
    fn products_match_windows_names() {
        let p = parse_products(PRODUCTS_SAMPLE).unwrap();
        assert_eq!(find_pfid(&p, "NVIDIA GeForce RTX 3070"), Some(933));
        assert_eq!(find_pfid(&p, "NVIDIA GeForce RTX 3050 Laptop GPU"), Some(963));
        assert_eq!(find_pfid(&p, "NVIDIA GeForce RTX 5070"), Some(1070));
        assert_eq!(find_pfid(&p, "NVIDIA GeForce RTX 3050"), None, "desktop and laptop differ");
    }

    #[test]
    fn driver_answer() {
        // Trimmed from the real answer for pfid 933 (2026-12-11).
        let v: serde_json::Value = serde_json::from_str(r#"{"Success":"1","IDS":[{"downloadInfo":{"Success":"1","Name":"GeForce%20Game%20Ready%20Driver","Version":"621.47","ReleaseDateTime":"Tue Dec 01, 2026","DetailsURL":"https://www.nvidia.com/en-gb/drivers/details/289077/","IsBeta":"0"}}]}"#).unwrap();
        let d = parse_driver(&v).unwrap();
        assert_eq!(d.version, "621.47");
        assert_eq!(d.date.as_deref(), Some("2026-12-01"));
        assert_eq!(d.name, "GeForce Game Ready Driver");
        assert!(d.page.unwrap().contains("289077"));
        assert!(parse_driver(&serde_json::json!({"Success": "0"})).is_err());
    }
}
