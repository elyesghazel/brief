//! Unsubscribing from a mailing list through its List-Unsubscribe header (RFC 2369) and the
//! one-click POST of RFC 8058. The header is written by whoever sent the mail, so everything in
//! it is checked before brief shows or uses it: one-click only goes to a public https address,
//! a mailto: only to a single address, and nothing with control or direction-changing characters
//! is shown at all.

use std::net::IpAddr;
use std::time::Duration;

/// How a mail can be unsubscribed from, best first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsub {
    /// RFC 8058: an empty-handed POST of `List-Unsubscribe=One-Click` to this https URL.
    OneClick(String),
    /// A mail to this address, with the subject and body the link asks for.
    Mail { to: String, subject: String, body: String },
    /// A page to open in the browser.
    Link(String),
}

impl Unsub {
    /// The host or address the request goes to, for the confirmation.
    pub fn target(&self) -> String {
        match self {
            Unsub::OneClick(u) | Unsub::Link(u) => host_of(u).unwrap_or_default().to_owned(),
            Unsub::Mail { to, .. } => to.clone(),
        }
    }
}

/// Longest URL brief accepts from the header.
const MAX_URL: usize = 2048;

/// No control characters, no bidi overrides or invisible marks that would make the shown text
/// differ from what is used, no spaces.
fn clean(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_URL
        && !s.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}' | '\u{00ad}')
        })
}

/// The host of an http(s) URL as written; None when it is not one or looks wrong.
pub fn host_of(url: &str) -> Option<&str> {
    let lower = url.get(..8)?.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return None;
    };
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    // user:pass@host hides the real host behind a believable name
    if authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.split(':').next()?,
    };
    let ok = !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'));
    ok.then_some(host)
}

/// Whether a host may get the one-click POST: a public DNS name, never an IP literal, localhost
/// or a one-label intranet name, so a mail cannot make brief poke at the local network.
fn public_name(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.parse::<IpAddr>().is_err()
        && h.contains('.')
        && !h.contains(':')
        && !["localhost", ".localhost", ".local", ".internal", ".lan", ".home", ".arpa"].iter().any(|s| h == *s || h.ends_with(s))
}

/// An address the name resolves to that is not on the public internet.
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || v.is_unspecified() || v.is_broadcast() || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1])),
        IpAddr::V6(v) => {
            let seg = v.segments()[0];
            v.is_loopback() || v.is_unspecified() || seg & 0xfe00 == 0xfc00 || seg & 0xffc0 == 0xfe80 || v.to_ipv4_mapped().is_some_and(|m| private(IpAddr::V4(m)))
        }
    }
}

/// The `<...>` entries of a List-Unsubscribe value, unfolded.
fn entries(value: &str) -> Vec<String> {
    let flat: String = value.chars().filter(|c| *c != '\r' && *c != '\n').collect();
    let mut out = Vec::new();
    let mut rest = flat.as_str();
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start + 1..].find('>') else { break };
        out.push(rest[start + 1..start + 1 + len].trim().to_owned());
        rest = &rest[start + 1 + len + 1..];
        if out.len() >= 8 {
            break;
        }
    }
    out
}

/// What to do with a mail's List-Unsubscribe and List-Unsubscribe-Post values; None when
/// neither gives anything brief will use.
pub fn parse(list: &str, post: Option<&str>) -> Option<Unsub> {
    let one_click = post.is_some_and(|p| p.chars().filter(|c| !c.is_whitespace()).collect::<String>().eq_ignore_ascii_case("List-Unsubscribe=One-Click"));
    let urls: Vec<String> = entries(list).into_iter().filter(|u| clean(u)).collect();
    let https = |u: &&String| u.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    if one_click && let Some(u) = urls.iter().filter(https).find(|u| host_of(u).is_some_and(public_name)) {
        return Some(Unsub::OneClick(u.clone()));
    }
    for u in &urls {
        if !u.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("mailto:")) {
            continue;
        }
        let Some(d) = crate::mailto::parse(u) else { continue };
        let Ok(to) = crate::smtp::mailboxes(&d.to) else { continue };
        // exactly one recipient, nothing on cc / bcc: an unsubscribe mail goes to the list only
        if to.len() != 1 || !d.cc.trim().is_empty() || !d.bcc.trim().is_empty() {
            continue;
        }
        let subject: String = d.subject.chars().filter(|c| !c.is_control()).take(200).collect();
        let body: String = d.body.chars().take(2000).collect();
        return Some(Unsub::Mail {
            to: to[0].email.to_string(),
            subject: if subject.trim().is_empty() { "unsubscribe".into() } else { subject },
            body: if body.trim().is_empty() { "unsubscribe".into() } else { body },
        });
    }
    urls.iter().find(|u| host_of(u).is_some()).map(|u| Unsub::Link(u.clone()))
}

/// The unsubscribe of a raw message's headers.
pub fn of_message(msg: &mail_parser::Message<'_>) -> Option<Unsub> {
    let headers = msg.headers();
    let raw = |name: &str| headers.get(name).map(|h| String::from_utf8_lossy(h.raw_value()).into_owned());
    parse(&raw("list-unsubscribe")?, raw("list-unsubscribe-post").as_deref())
}

/// A URL for the confirmation: shortened in the middle, the host always whole.
pub fn shown(url: &str) -> String {
    let n = url.chars().count();
    if n <= 90 {
        return url.to_owned();
    }
    let head: String = url.chars().take(60).collect();
    let tail: String = url.chars().skip(n - 25).collect();
    format!("{head}…{tail}")
}

/// The RFC 8058 POST. No cookies, no credentials, no redirects; refuses a name that resolves to
/// a private address. Ok with the status line on a 2xx answer.
pub fn post(url: &str) -> Result<String, String> {
    let host = host_of(url).filter(|h| public_name(h)).ok_or("not a public https address")?;
    let port = url[8 + host.len()..].strip_prefix(':').and_then(|p| p.split(['/', '?', '#']).next()?.parse::<u16>().ok()).unwrap_or(443);
    use std::net::ToSocketAddrs as _;
    let addrs: Vec<_> = (host, port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
    if addrs.is_empty() || addrs.iter().any(|a| private(a.ip())) {
        return Err(format!("{host} points into a private network, not sending"));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("brief")
        .build()
        .into();
    let resp = agent
        .post(url)
        .content_type("application/x-www-form-urlencoded")
        .send("List-Unsubscribe=One-Click")
        .map_err(|e| format!("{host}: {e}"))?;
    let status = resp.status();
    if status.is_success() {
        Ok(format!("{host} answered {}", status.as_u16()))
    } else {
        Err(format!("{host} answered {}", status.as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_click_needs_post_and_public_https() {
        let list = "<mailto:leave@list.example.com?subject=unsub>,\r\n <https://news.example.com/u/abc>";
        assert_eq!(parse(list, Some("List-Unsubscribe=One-Click")), Some(Unsub::OneClick("https://news.example.com/u/abc".into())));
        // without the Post header the mailto comes first
        assert!(matches!(parse(list, None), Some(Unsub::Mail { ref to, ref subject, .. }) if to == "leave@list.example.com" && subject == "unsub"));
        // http, IP literals, localhost and user@host never get the POST
        for bad in ["<http://news.example.com/u>", "<https://127.0.0.1/u>", "<https://localhost/u>", "<https://intranet/u>", "<https://good.example.com@evil.example.net/u>", "<https://[::1]/u>"] {
            assert!(!matches!(parse(bad, Some("List-Unsubscribe=One-Click")), Some(Unsub::OneClick(_))), "{bad}");
        }
    }

    #[test]
    fn hostile_values_are_dropped() {
        assert_eq!(parse("<https://news.example.com/\u{202e}moc.evil>", Some("List-Unsubscribe=One-Click")), None);
        assert_eq!(parse("<javascript:alert(1)>", None), None);
        assert_eq!(parse("<file:///etc/passwd>", None), None);
        assert_eq!(parse("no brackets at all", None), None);
        // more than one recipient or a cc in the mailto is not an unsubscribe
        assert_eq!(parse("<mailto:a@x.ch,b@y.ch>", None), None);
        assert_eq!(parse("<mailto:a@x.ch?cc=boss@y.ch>", None), None);
        // a page to open stays possible for plain links
        assert_eq!(parse("<http://news.example.com/u?id=1>", None), Some(Unsub::Link("http://news.example.com/u?id=1".into())));
    }

    #[test]
    fn hosts() {
        assert_eq!(host_of("https://News.example.com:8443/x"), Some("News.example.com"));
        assert_eq!(host_of("https://a@b.com/"), None);
        assert!(private("10.1.2.3".parse().unwrap()) && private("fd00::1".parse().unwrap()) && !private("1.1.1.1".parse().unwrap()));
        assert!(shown(&format!("https://x.com/{}", "a".repeat(200))).contains('…'));
    }

    #[test]
    fn from_a_message() {
        let raw = b"From: News <news@example.com>\r\nList-Unsubscribe: <https://news.example.com/u/1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\nSubject: x\r\n\r\nhi\r\n";
        let msg = mail_parser::MessageParser::default().parse(raw).unwrap();
        assert_eq!(of_message(&msg), Some(Unsub::OneClick("https://news.example.com/u/1".into())));
    }
}
