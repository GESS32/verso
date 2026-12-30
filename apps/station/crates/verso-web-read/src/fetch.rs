//! Download a page: public addresses only, short time limits, a size cap and the page's own text encoding.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use url::{Host, Url};

/// Larger pages are cut here: the beginning holds the article on almost every site.
pub const MAX_BYTES: usize = 2 << 20;
const CONNECT: Duration = Duration::from_secs(2);
const TOTAL: Duration = Duration::from_secs(5);
const REDIRECTS: usize = 5;

pub enum Fetched {
    Html { url: String, html: String },
    Text { url: String, text: String },
    Failed { status: &'static str, detail: String },
}

/// A page from the internet can tell the model to read an address of the home network, such as a router, and send
/// what it finds elsewhere: so names resolve to public addresses only, and literal addresses are checked too.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => public_v4(v4),
            None => {
                let [first, second, ..] = ip.segments();
                !(ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || first & 0xfe00 == 0xfc00 // unique local, the tailnet among them
                    || first & 0xffc0 == 0xfe80 // link-local
                    || (first == 0x2001 && second == 0x0db8)) // documentation
            }
        },
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || ip.is_multicast()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b)) // shared address space: carrier NAT, Tailscale
        || (a == 198 && (18..20).contains(&b))) // benchmarking
}

/// Why the address cannot be read, if it cannot. `private`: addresses of the home network are allowed, for tests.
pub fn refused(url: &Url, private: bool) -> Option<(&'static str, String)> {
    if !matches!(url.scheme(), "http" | "https") {
        return Some(("invalid_url", format!("{} is not an http or https address", url.scheme())));
    }
    let ip = match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip),
        Some(Host::Domain(_)) => return None,
        None => return Some(("invalid_url", "the address has no host".into())),
    };
    (!private && !public(ip)).then(|| ("private_address", format!("{ip} is not a public address")))
}

/// Resolves names to their public addresses only.
struct PublicOnly;

const NO_PUBLIC: &str = "has no public address";

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            let public: Vec<SocketAddr> = found.into_iter().filter(|a| public(a.ip())).collect();
            if public.is_empty() {
                return Err(format!("{host} {NO_PUBLIC}").into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

pub fn client(private: bool) -> reqwest::Result<reqwest::Client> {
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= REDIRECTS {
            attempt.error("too many redirects")
        } else if let Some((_, why)) = refused(attempt.url(), private) {
            attempt.error(why)
        } else {
            attempt.follow()
        }
    });
    let builder = reqwest::Client::builder();
    let builder = if private { builder } else { builder.dns_resolver(std::sync::Arc::new(PublicOnly)) };
    builder
        .redirect(policy)
        .connect_timeout(CONNECT)
        .timeout(TOTAL)
        // An honest name: posing as a browser did not open a single site that refused this one.
        .user_agent(concat!("Mozilla/5.0 (compatible; verso-web-read/", env!("CARGO_PKG_VERSION"), ")"))
        .build()
}

pub async fn fetch(client: &reqwest::Client, url: &Url, private: bool) -> Fetched {
    let failed = |status, detail: String| Fetched::Failed { status, detail };
    if let Some((status, why)) = refused(url, private) {
        return failed(status, why);
    }
    let request =
        client.get(url.clone()).header("accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.5");
    let response = match request.header("accept-language", "ru,en;q=0.8").send().await {
        Ok(response) => response,
        Err(e) => return failed_request(e),
    };
    let status = response.status();
    let final_url = response.url().to_string();
    match status.as_u16() {
        200..=299 => {}
        401 | 403 | 407 | 429 | 451 => return failed("access_denied", format!("HTTP {status}")),
        404 | 410 => return failed("not_found", format!("HTTP {status}")),
        _ => return failed("fetch_failed", format!("HTTP {status}")),
    }
    let media = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_owned();
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(chunk) => body.extend_from_slice(&chunk),
            Err(e) => return failed_request(e),
        }
        if body.len() >= MAX_BYTES {
            body.truncate(MAX_BYTES);
            break;
        }
    }
    let kind = media.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let text = decode(&body, &media);
    match kind.as_str() {
        "text/html" | "application/xhtml+xml" => Fetched::Html { url: final_url, html: text },
        "text/plain" | "text/markdown" | "application/json" => Fetched::Text { url: final_url, text },
        "" if text.trim_start().get(..200).unwrap_or(&text).to_ascii_lowercase().contains("<html") => {
            Fetched::Html { url: final_url, html: text }
        }
        _ => failed("unsupported_type", format!("{kind} is not a web page")),
    }
}

fn failed_request(e: reqwest::Error) -> Fetched {
    let mut detail = e.to_string();
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        detail = format!("{detail}: {s}");
        source = s.source();
    }
    let status = if e.is_timeout() {
        "timeout"
    } else if detail.contains(NO_PUBLIC) || detail.contains("is not a public address") {
        "private_address"
    } else {
        "fetch_failed"
    };
    Fetched::Failed { status, detail }
}

/// The charset from the header, else from a meta tag near the beginning, else UTF-8 (a BOM wins over both).
pub fn decode(body: &[u8], media: &str) -> String {
    let label = charset(media).or_else(|| {
        let head = String::from_utf8_lossy(&body[..body.len().min(4096)]).to_ascii_lowercase();
        charset(&head)
    });
    let encoding = label.and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes())).unwrap_or(encoding_rs::UTF_8);
    encoding.decode(body).0.into_owned()
}

fn charset(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let at = lower.find("charset=")? + "charset=".len();
    let value: String = lower[at..]
        .trim_start_matches(['"', '\''])
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || "-_:.".contains(*c))
        .collect();
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_are_read() {
        for private in ["127.0.0.1", "10.1.2.3", "192.168.1.20", "172.20.0.1", "100.100.1.2", "169.254.1.1", "0.0.0.0"]
        {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        for private in ["::1", "fd7a:115c:a1e0::1", "fe80::1", "::ffff:192.168.0.1"] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        for open in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(public(open.parse().unwrap()), "{open}");
        }
        let url = |s: &str| Url::parse(s).unwrap();
        assert_eq!(refused(&url("http://192.168.0.1/admin"), false).unwrap().0, "private_address");
        assert_eq!(refused(&url("http://[::1]:8790/"), false).unwrap().0, "private_address");
        assert_eq!(refused(&url("file:///etc/passwd"), false).unwrap().0, "invalid_url");
        assert!(refused(&url("https://example.com/"), false).is_none());
        assert!(refused(&url("http://192.168.0.1/"), true).is_none());
    }

    #[test]
    fn the_page_encoding_is_respected() {
        let (cp1251, _, _) = encoding_rs::WINDOWS_1251.encode("\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}");
        let html = [b"<html><head><meta charset=\"windows-1251\"></head><body>".as_slice(), &cp1251].concat();
        assert!(decode(&html, "text/html").contains("\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}"));
        assert!(decode(&cp1251, "text/html; charset=windows-1251").starts_with('\u{41f}'));
        assert_eq!(decode("caf\u{e9}".as_bytes(), "text/plain"), "caf\u{e9}");
    }
}
