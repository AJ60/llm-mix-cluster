//! Optional Web Search & URL Fetch tools with strict outbound network safety validation
//! (blocks loopback, RFC1918 private networks, link-local metadata IPs, and non-HTTP(S) schemes).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use url::Url;

pub fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_v4(v4),
        IpAddr::V6(v6) => is_blocked_v6(v6),
    }
}

fn is_blocked_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_multicast()
        || o[0] == 0 // 0.0.0.0/8 "this network"
        || (o[0] == 100 && (o[1] & 0b1100_0000) == 64) // CGNAT 100.64.0.0/10
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 IETF protocol assignments
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // 198.18.0.0/15 benchmarking
        || o[0] >= 240 // 240.0.0.0/4 reserved
}

fn is_blocked_v6(ip: Ipv6Addr) -> bool {
    // Covers both ::ffff:a.b.c.d (mapped) and ::a.b.c.d (IPv4-compatible) forms.
    if let Some(v4) = ip.to_ipv4_mapped().or_else(|| ip.to_ipv4()) {
        return is_blocked_v4(v4);
    }
    let segs = ip.segments();
    let seg0 = segs[0];
    // NAT64 64:ff9b::/96 may embed a private/loopback IPv4 in the last 32 bits.
    let is_nat64 = segs[0] == 0x0064
        && segs[1] == 0xff9b
        && segs[2] == 0
        && segs[3] == 0
        && segs[4] == 0
        && segs[5] == 0;
    let is_discard = segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0;
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_nat64
        || is_discard
        || (seg0 & 0xfe00) == 0xfc00 // unique local fc00::/7
        || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg0 & 0xffc0) == 0xfec0 // deprecated site-local fec0::/10
}

#[derive(Debug, Clone)]
pub struct ValidatedPublicTarget {
    pub url: Url,
    pub bare_host: String,
    pub pinned_addrs: Vec<SocketAddr>,
}

fn validate_url_syntax(raw: &str) -> Result<(Url, String, u16), String> {
    let parsed = Url::parse(raw.trim()).map_err(|_| "Invalid URL format".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Only http:// and https:// URLs are permitted".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URLs with embedded credentials are not permitted".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL must contain a valid hostname".to_string())?;
    let bare_host = host.trim_matches(|c| c == '[' || c == ']').to_string();
    let lower = bare_host.to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
    {
        return Err("Private or loopback hostnames are blocked".to_string());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    Ok((parsed, bare_host, port))
}

pub fn validate_public_http_url(raw: &str) -> Result<Url, String> {
    let (parsed, bare_host, port) = validate_url_syntax(raw)?;
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Private, loopback, or link-local IP addresses are blocked".to_string());
        }
        return Ok(parsed);
    }

    let addrs: Vec<_> = (bare_host.as_str(), port)
        .to_socket_addrs()
        .map_err(|_| "Hostname resolution failed".to_string())?
        .collect();
    if addrs.is_empty() {
        return Err("Hostname resolved to no addresses".to_string());
    }
    for addr in addrs {
        if is_blocked_ip(addr.ip()) {
            return Err("Hostname resolves to a blocked private/loopback address".to_string());
        }
    }

    Ok(parsed)
}

/// Performs a single atomic DNS lookup + SSRF range check so callers can pin
/// `reqwest::ClientBuilder::resolve_to_addrs` without a TOCTOU DNS-rebinding window.
pub async fn resolve_and_validate_public_url(raw: &str) -> Result<ValidatedPublicTarget, String> {
    let (parsed, bare_host, port) = validate_url_syntax(raw)?;
    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        if is_blocked_ip(ip) {
            return Err("Private, loopback, or link-local IP addresses are blocked".to_string());
        }
        return Ok(ValidatedPublicTarget {
            url: parsed,
            bare_host,
            pinned_addrs: vec![SocketAddr::new(ip, port)],
        });
    }

    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((bare_host.as_str(), port))
        .await
        .map_err(|_| "Hostname resolution failed".to_string())?
        .collect();
    if addrs.is_empty() {
        return Err("Hostname resolved to no addresses".to_string());
    }
    for addr in &addrs {
        if is_blocked_ip(addr.ip()) {
            return Err("Hostname resolves to a blocked private/loopback address".to_string());
        }
    }
    Ok(ValidatedPublicTarget {
        url: parsed,
        bare_host,
        pinned_addrs: addrs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_private_loopback_and_metadata_urls() {
        assert!(validate_public_http_url("http://127.0.0.1:8080/secret").is_err());
        assert!(validate_public_http_url("http://169.254.169.254/latest/meta-data/").is_err());
        assert!(validate_public_http_url("http://192.168.1.1/admin").is_err());
        assert!(validate_public_http_url("http://10.0.0.5/").is_err());
        assert!(validate_public_http_url("http://0.1.2.3/").is_err());
        assert!(validate_public_http_url("http://192.0.0.1/").is_err());
        assert!(validate_public_http_url("http://198.18.0.1/").is_err());
        assert!(validate_public_http_url("http://240.0.0.1/").is_err());
        assert!(validate_public_http_url("http://[64:ff9b::127.0.0.1]/").is_err());
        assert!(validate_public_http_url("http://[::127.0.0.1]/").is_err());
        assert!(validate_public_http_url("http://[::ffff:169.254.169.254]/").is_err());
        assert!(validate_public_http_url("http://[100::1]/").is_err());
        assert!(validate_public_http_url("http://[fec0::1]/").is_err());
        assert!(validate_public_http_url("http://localhost:3000/").is_err());
        assert!(validate_public_http_url("file:///etc/passwd").is_err());
        assert!(validate_public_http_url("http://user:pass@93.184.216.34/docs").is_err());
        assert!(validate_public_http_url("http://user@93.184.216.34/docs").is_err());
        assert!(validate_public_http_url("https://93.184.216.34/docs").is_ok());
    }

    #[tokio::test]
    async fn atomic_public_target_pins_ip_and_blocks_nat64() {
        let ok = resolve_and_validate_public_url("https://93.184.216.34/docs")
            .await
            .expect("public IP allowed");
        assert_eq!(ok.bare_host, "93.184.216.34");
        assert_eq!(ok.pinned_addrs.len(), 1);
        assert!(
            resolve_and_validate_public_url("http://[64:ff9b::127.0.0.1]/")
                .await
                .is_err()
        );
        assert!(resolve_and_validate_public_url("http://0.1.2.3/")
            .await
            .is_err());
    }
}
