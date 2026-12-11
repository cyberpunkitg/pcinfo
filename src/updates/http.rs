//! HTTP for the update checks: ureq (blocking, runs on the check's own thread), TLS through
//! Windows' own SChannel and certificate store (native-tls), 10 s timeout, PC Info's user
//! agent. Nothing about this PC is sent beyond what each URL itself contains (a GPU product
//! id, a board model).

use std::sync::OnceLock;
use std::time::Duration;

/// The longest answer accepted (the NVIDIA product list is ~100 KB).
const LIMIT: u64 = 4 << 20;

fn agent() -> &'static ureq::Agent {
    static A: OnceLock<ureq::Agent> = OnceLock::new();
    A.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .user_agent(concat!("pcinfo/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .into()
    })
}

/// GET `url` as text; errors are short sentences for the UI.
pub fn get_text(url: &str) -> Result<String, String> {
    let host = url.split('/').nth(2).unwrap_or(url);
    let mut resp = agent().get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(code) => format!("{host} answered HTTP {code}"),
        ureq::Error::Timeout(_) => format!("{host} did not answer within 10 s"),
        e => format!("could not reach {host}: {e}"),
    })?;
    resp.body_mut().with_config().limit(LIMIT).read_to_string().map_err(|e| format!("reading the answer of {host}: {e}"))
}

/// GET `url` as JSON.
pub fn get_json(url: &str) -> Result<serde_json::Value, String> {
    let text = get_text(url)?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("unexpected answer from {} ({e})", url.split('/').nth(2).unwrap_or(url)))
}

/// Percent-encodes a query value.
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
