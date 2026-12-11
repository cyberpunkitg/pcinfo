//! AMD Software (Radeon drivers). UNOFFICIAL (beta): the files AMD Software: Adrenalin
//! Edition itself reads to look for updates, not a documented API.
//!
//! `version.json` lists the release channels, each with the URL of its details file; a
//! details file names the release ("26.11.2"), its date, release notes, and the GPUs it
//! supports as "DEVICE-REVISION" ("7550-C0"). The WHQL channel is asked first, then the
//! maintenance channel (RDNA 1 and 2 moved there). The installed release comes from ADLX.

use super::{Kind, SystemInfo, UpdateItem, UpdateProvider, http, status_of, version};
use crate::hw::Vendor;

const INDEX: &str = "https://drivers.amd.com/drivers/installer/json/version.json";
const FALLBACK_PAGE: &str = "https://www.amd.com/en/support/download/drivers.html";
/// Channels in `version.json`, in the order they are tried, with a word for the UI.
const CHANNELS: [(&str, &str); 2] = [("Consumer_Whql_Win10", "WHQL release"), ("Consumer_Maintenance_Win10", "maintenance release (RDNA 1 / 2)")];

pub struct Amd;

impl UpdateProvider for Amd {
    fn name(&self) -> &'static str {
        "AMD"
    }

    fn applies(&self, sys: &SystemInfo) -> bool {
        sys.gpus.iter().any(|g| g.vendor == Vendor::Amd)
    }

    fn check(&self, sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        let index = http::get_json(INDEX)?;
        // Details files, fetched once each when first needed.
        let mut details: Vec<Option<Vec<Release>>> = vec![None; CHANNELS.len()];
        let mut out = Vec::new();
        for g in sys.gpus.iter().filter(|g| g.vendor == Vendor::Amd) {
            let sku = sku_of(g.device_id, g.revision);
            let mut found = None;
            for (i, (key, word)) in CHANNELS.iter().enumerate() {
                if details[i].is_none() {
                    let url = index[*key]["url"].as_str().ok_or_else(|| format!("AMD's version list has no {key} entry"))?;
                    details[i] = Some(parse_details(&http::get_json(url)?)?);
                }
                if let Some(r) = details[i].as_ref().and_then(|list| list.iter().find(|r| r.supports(&sku))) {
                    found = Some((r.clone(), *word));
                    break;
                }
            }
            let component = format!("{} driver (AMD Software)", g.name);
            out.push(match found {
                Some((r, word)) => UpdateItem {
                    status: status_of(g.release.as_deref(), Some(&r.version)),
                    component,
                    kind: Kind::Driver,
                    current: g.release.clone(),
                    latest: Some(r.version),
                    date: r.date,
                    severity: None,
                    url: Some(r.notes.unwrap_or_else(|| FALLBACK_PAGE.into())),
                    source: self.name().into(),
                    note: Some(format!("AMD Software {word}")),
                },
                None => UpdateItem {
                    component,
                    kind: Kind::Driver,
                    current: g.release.clone(),
                    latest: None,
                    date: None,
                    severity: None,
                    url: Some(FALLBACK_PAGE.into()),
                    source: self.name().into(),
                    status: super::Status::Unknown,
                    note: Some(format!("This GPU ({}) is not in AMD's current driver lists (older cards get legacy drivers): look it up on AMD's page.", sku.trim_end_matches('-'))),
                },
            });
        }
        Ok(out)
    }
}

/// "7550-C0", or "7550-" (matches any revision) when the revision is not known.
fn sku_of(device: u32, revision: Option<u32>) -> String {
    match revision {
        Some(r) => format!("{device:04X}-{r:02X}"),
        None => format!("{device:04X}-"),
    }
}

#[derive(Clone, Debug)]
struct Release {
    version: String,
    date: Option<String>,
    notes: Option<String>,
    skus: Vec<String>,
}

impl Release {
    fn supports(&self, sku: &str) -> bool {
        self.skus.iter().any(|s| if sku.ends_with('-') { s.to_uppercase().starts_with(sku) } else { s.eq_ignore_ascii_case(sku) })
    }
}

fn parse_details(v: &serde_json::Value) -> Result<Vec<Release>, String> {
    let list = v.as_array().ok_or("unexpected details file from AMD")?;
    let s = |e: &serde_json::Value, k: &str| e[k].as_str().map(str::to_string).filter(|x| !x.is_empty());
    let out: Vec<Release> = list
        .iter()
        .filter_map(|e| {
            Some(Release {
                version: s(e, "externalbuildversion")?,
                date: s(e, "releasedate").as_deref().and_then(version::iso_date),
                notes: s(e, "releasenotes"),
                skus: e["skus"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            })
        })
        .collect();
    if out.is_empty() { Err("AMD's details file lists no release".into()) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_and_skus() {
        // Trimmed from DrvDldDetails_Consumer_WHQL_Win11.json (2026-12-11).
        let v: serde_json::Value = serde_json::from_str(
            r#"[{"edition":"AMD Software: Adrenalin Edition","externalbuildversion":"26.11.2","internalbuildversion":"26.20.29.02-261116a-206168C-AMD-Software-Adrenalin-Edition","releasedate":"11/18/2026","releasenotes":"https://www.amd.com/en/resources/support-articles/release-notes/rn-rad-win-26-11-2.html","skus":["1114-00","7550-C0","7550-C2"]}]"#,
        )
        .unwrap();
        let r = parse_details(&v).unwrap();
        assert_eq!(r[0].version, "26.11.2");
        assert_eq!(r[0].date.as_deref(), Some("2026-11-18"));
        assert!(r[0].supports(&sku_of(0x7550, Some(0xC0))));
        assert!(!r[0].supports(&sku_of(0x7550, Some(0xC1))));
        assert!(r[0].supports(&sku_of(0x7550, None)));
        assert!(!r[0].supports(&sku_of(0x73BF, Some(0xC1))));
        assert!(parse_details(&serde_json::json!({})).is_err());
    }
}
