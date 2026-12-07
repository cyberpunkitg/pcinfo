//! Windows Event Log through wevtapi: an XPath query over a channel, each event rendered
//! as XML and parsed into provider, id, time and its EventData values. Works without admin
//! for the System and Application logs.

use chrono::{DateTime, Utc};
use windows::Win32::System::EventLog::*;
use windows::core::HSTRING;

#[derive(Clone, Debug)]
pub struct Event {
    pub provider: String,
    pub id: u32,
    pub time: DateTime<Utc>,
    /// EventData (or UserData) values in order, with their Name attribute ("" when unnamed).
    pub data: Vec<(String, String)>,
}

impl Event {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.data.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }
    /// Unnamed values by position.
    pub fn at(&self, i: usize) -> Option<&str> {
        self.data.get(i).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }
    pub fn get_u64(&self, name: &str) -> Option<u64> {
        let v = self.get(name)?.trim();
        match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => v.parse().ok(),
        }
    }
}

/// Events of `channel` matching `xpath`, newest first when `newest_first`, at most `max`.
pub fn query(channel: &str, xpath: &str, newest_first: bool, max: usize) -> Vec<Event> {
    let mut out = Vec::new();
    let mut flags = EvtQueryChannelPath.0;
    if newest_first {
        flags |= EvtQueryReverseDirection.0;
    }
    let Ok(results) = (unsafe { EvtQuery(None, &HSTRING::from(channel), &HSTRING::from(xpath), flags) }) else {
        return out;
    };
    let mut buf: Vec<u16> = vec![0; 16 * 1024];
    'outer: loop {
        let mut handles = [0isize; 64];
        let mut got = 0u32;
        if unsafe { EvtNext(results, &mut handles, u32::MAX, 0, &mut got) }.is_err() || got == 0 {
            break;
        }
        for &h in &handles[..got as usize] {
            let ev = EVT_HANDLE(h);
            if out.len() < max
                && let Some(xml) = render_xml(ev, &mut buf)
                && let Some(e) = parse(&xml)
            {
                out.push(e);
            }
            unsafe {
                let _ = EvtClose(ev);
            }
        }
        if out.len() >= max {
            break 'outer;
        }
    }
    unsafe {
        let _ = EvtClose(results);
    }
    out
}

fn render_xml(ev: EVT_HANDLE, buf: &mut Vec<u16>) -> Option<String> {
    let mut used = 0u32;
    let mut props = 0u32;
    let size = |b: &Vec<u16>| (b.len() * 2) as u32;
    let first = unsafe { EvtRender(None, ev, EvtRenderEventXml.0, size(buf), Some(buf.as_mut_ptr().cast()), &mut used, &mut props) };
    if first.is_err() {
        if used as usize <= buf.len() * 2 {
            return None;
        }
        buf.resize(used as usize / 2 + 1, 0);
        unsafe { EvtRender(None, ev, EvtRenderEventXml.0, size(buf), Some(buf.as_mut_ptr().cast()), &mut used, &mut props) }.ok()?;
    }
    let n = (used as usize / 2).min(buf.len());
    let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn parse(xml: &str) -> Option<Event> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    let sys = child(root, "System")?;
    let provider = child(sys, "Provider")?.attribute("Name").unwrap_or_default().to_string();
    let id = child(sys, "EventID")?.text()?.trim().parse().ok()?;
    let time = child(sys, "TimeCreated")?.attribute("SystemTime")?;
    let time = DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc);
    let mut data = Vec::new();
    if let Some(ed) = child(root, "EventData") {
        for d in ed.children().filter(|c| c.is_element()) {
            if d.tag_name().name() == "Data" {
                data.push((d.attribute("Name").unwrap_or_default().to_string(), d.text().unwrap_or_default().trim().to_string()));
            }
        }
    } else if let Some(ud) = child(root, "UserData") {
        // UserData: one provider-specific element whose leaf children are the values.
        for leaf in ud.descendants().filter(|n| n.is_element() && !n.children().any(|c| c.is_element())) {
            data.push((leaf.tag_name().name().to_string(), leaf.text().unwrap_or_default().trim().to_string()));
        }
    }
    Some(Event { provider, id, time, data })
}
