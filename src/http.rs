//! What every HTTP connection Pult makes has in common: certificates are checked by macOS, and a failure can tell a
//! certificate that wasn't trusted from a connection that broke.
//!
//! Pult used to check certificates against the Mozilla roots built into the program. On a Mac whose security
//! software inspects TLS with its own root certificate (trusted by the system), every download from a site it
//! inspects failed at once as "the download broke": the program didn't trust the root the system did. The system's
//! verifier trusts exactly what macOS trusts, so such a Mac works, and a certificate macOS rejects is still rejected.

use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::typestate::AgentScope;

/// An agent builder with Pult's defaults: macOS checks certificates, and the user agent names Pult.
pub fn builder() -> ConfigBuilder<AgentScope> {
    ureq::Agent::config_builder()
        .tls_config(TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build())
        .user_agent(concat!("pult/", env!("CARGO_PKG_VERSION")))
}

/// The failure was about the server's certificate (not trusted, expired, wrong name), not the network.
pub fn is_certificate(error: &ureq::Error) -> bool {
    match error {
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => true,
        ureq::Error::Io(io) => certificate_text(&io.to_string()),
        other => certificate_text(&other.to_string()),
    }
}

fn certificate_text(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("certificate") || text.contains("unknownissuer") || text.contains("unknown issuer")
}

/// Write a failed request to `network.log` in Pult's data folder: what was asked and the error as it came, so a
/// failure can be told from the files (the window shows only a short text). The log starts over past a megabyte.
pub fn log_failure(what: &str, url: &str, error: &ureq::Error) {
    use std::io::Write as _;
    let Some(dir) = dirs::data_dir().map(|dir| dir.join("pult")) else { return };
    let path = dir.join("network.log");
    if std::fs::metadata(&path).is_ok_and(|meta| meta.len() > 1 << 20) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(file, "{when} {what} {} — {error}", host(url));
    }
}

/// The host of a URL, for a message ("github.com").
pub fn host(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).split(['/', ':', '?']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_comes_out_of_a_url() {
        assert_eq!(host("https://github.com/hitkey-io/pult/releases/download/x.dmg"), "github.com");
        assert_eq!(host("https://sync.example.com:8443/sync/v1"), "sync.example.com");
    }

    #[test]
    fn a_certificate_failure_is_told_apart() {
        assert!(certificate_text("invalid peer certificate: UnknownIssuer"));
        assert!(!certificate_text("connection reset by peer"));
    }

    /// The real network: a site with a valid certificate loads through the system verifier.
    #[test]
    #[ignore]
    fn live_a_valid_site_loads() {
        let agent: ureq::Agent = builder().http_status_as_error(false).build().into();
        let status = agent.get("https://github.com/").call().map(|response| response.status().as_u16());
        println!("{status:?}");
        assert!(status.is_ok());
    }

    /// The real network: a self-signed certificate is still refused, and the error says so.
    #[test]
    #[ignore]
    fn live_a_bad_certificate_is_refused() {
        let agent: ureq::Agent = builder().build().into();
        let error = agent.get("https://self-signed.badssl.com/").call().unwrap_err();
        println!("{error}");
        assert!(is_certificate(&error));
    }
}
