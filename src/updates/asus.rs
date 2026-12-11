//! ASUS motherboard BIOS. UNOFFICIAL (beta): the JSON service ASUS's own support page
//! (`asus.com/supportonly/<model>/helpdesk_bios/`) loads its BIOS list from, not a
//! documented API. Only the check: the BIOS is never downloaded or flashed by PC Info.
//!
//! The model and installed version come from SMBIOS (Win32_BaseBoard / Win32_BIOS); ASUS
//! numbers its BIOS versions as plain integers ("2604"). Versions ASUS marks as not
//! released (`IsRelease` "0", betas) are not offered.

use super::{Kind, SystemInfo, UpdateItem, UpdateProvider, http, status_of, version};

pub struct AsusBios;

fn api_url(model: &str) -> String {
    format!("https://www.asus.com/support/api/product.asmx/GetPDBIOS?website=global&model={}&cpu=&pdid=&siteID=www&sitelang=", http::encode(model))
}

/// The page the user downloads from.
fn page_url(model: &str) -> String {
    format!("https://www.asus.com/supportonly/{}/helpdesk_bios/", http::encode(model))
}

impl UpdateProvider for AsusBios {
    fn name(&self) -> &'static str {
        "ASUS BIOS"
    }

    fn applies(&self, sys: &SystemInfo) -> bool {
        sys.board_maker.as_deref().is_some_and(|m| m.to_uppercase().contains("ASUS")) && sys.board_model.is_some()
    }

    fn check(&self, sys: &SystemInfo) -> Result<Vec<UpdateItem>, String> {
        let model = sys.board_model.as_deref().ok_or("the board model is not known")?;
        let list = parse_bios_list(&http::get_json(&api_url(model))?)?;
        let latest = list.iter().filter(|b| b.released).max_by(|a, b| version::compare(&a.version, &b.version).unwrap_or(std::cmp::Ordering::Equal));
        let Some(latest) = latest else { return Err(format!("ASUS lists no released BIOS for {model}")) };
        let newer_beta = list.iter().any(|b| !b.released && version::compare(&b.version, &latest.version) == Some(std::cmp::Ordering::Greater));
        Ok(vec![UpdateItem {
            component: format!("BIOS ({model})"),
            kind: Kind::Bios,
            current: sys.bios_version.clone(),
            latest: Some(latest.version.clone()),
            date: latest.date.clone(),
            severity: latest.severity.clone(),
            url: Some(page_url(model)),
            source: self.name().into(),
            status: status_of(sys.bios_version.as_deref(), Some(&latest.version)),
            note: Some(if newer_beta { "A newer beta BIOS exists; only released versions are offered. Read the notes before flashing.".into() } else { "Read ASUS's notes before flashing; PC Info never flashes the BIOS.".into() }),
        }])
    }
}

#[derive(Debug)]
struct Bios {
    version: String,
    date: Option<String>,
    released: bool,
    severity: Option<String>,
}

fn parse_bios_list(v: &serde_json::Value) -> Result<Vec<Bios>, String> {
    if v["Status"].as_str() != Some("SUCCESS") {
        return Err(format!("ASUS answered: {}", v["Message"].as_str().unwrap_or("no BIOS list")));
    }
    let groups = v["Result"]["Obj"].as_array().ok_or("unexpected BIOS list from ASUS")?;
    let files = groups.iter().find(|g| g["Name"].as_str() == Some("BIOS")).and_then(|g| g["Files"].as_array()).ok_or("ASUS lists no BIOS for this board (is the model name right?)")?;
    let s = |f: &serde_json::Value, k: &str| f[k].as_str().map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
    Ok(files
        .iter()
        .filter_map(|f| {
            // "0" or empty means no severity given; otherwise ASUS's own wording if any.
            let severity = s(f, "Severity").filter(|x| x != "0").map(|level| s(f, "severityContentWording").unwrap_or(format!("level {level}")));
            Some(Bios { version: s(f, "Version")?, date: s(f, "ReleaseDate").as_deref().and_then(version::iso_date), released: s(f, "IsRelease").as_deref() == Some("1"), severity })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bios_list() {
        // Trimmed from the answer for ROG STRIX X870E-H GAMING WIFI7 (2026-12-11), plus a
        // made-up critical beta to check the filters.
        let v: serde_json::Value = serde_json::from_str(
            r#"{"Result":{"Count":3,"Obj":[{"Name":"BIOS","Count":3,"Files":[
                {"Version":"2701","ReleaseDate":"2026/12/05","IsRelease":"0","Severity":"3","severityContentWording":"Critical"},
                {"Version":"2604","ReleaseDate":"2026/11/26","IsRelease":"1","Severity":"0","severityContentWording":""},
                {"Version":"2503","ReleaseDate":"2026/09/22","IsRelease":"1","Severity":"0"}]},
                {"Name":"Firmware","Count":1,"Files":[{"Version":"4242: 250708","IsRelease":"1"}]}]},
              "Status":"SUCCESS","Message":"SUCCESS"}"#,
        )
        .unwrap();
        let l = parse_bios_list(&v).unwrap();
        assert_eq!(l.len(), 3);
        assert!(!l[0].released);
        assert_eq!(l[0].severity.as_deref(), Some("Critical"));
        assert_eq!(l[1].severity, None);
        assert_eq!(l[1].date.as_deref(), Some("2026-11-26"));
        assert!(parse_bios_list(&serde_json::json!({"Status": "FAIL", "Message": "no model"})).is_err());
        assert_eq!(page_url("ROG STRIX X870E-H GAMING WIFI7"), "https://www.asus.com/supportonly/ROG%20STRIX%20X870E-H%20GAMING%20WIFI7/helpdesk_bios/");
    }
}
