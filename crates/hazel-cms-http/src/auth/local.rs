//! The sign-in for hazel on your own computer (`local_sign_in`): a button that signs in whoever presses it, as an
//! admin. So it has to stay on that computer. Three things see to it: `public_url` has to be a local address, every
//! request has to come in under one, and it must not come straight from the internet.
//!
//! None of this helps behind a proxy that hides both the address people use and where they are.

use std::net::{IpAddr, SocketAddr};

use axum::extract::ConnectInfo;
use http::request::Parts;
use http::{HeaderMap, header};

/// The id in `/auth/login?provider=…`, in sessions, and (as its issuer) of the person it signs in.
pub const ID: &str = "this-computer";
/// The name on the button, for those who show the list of `/auth/providers` themselves.
pub const NAME: &str = "This computer";
/// The name of the person it signs in.
pub const PERSON: &str = "Local admin";

/// Whether `host` (`localhost:8080`, as in a `Host` header) names this computer.
fn is_local_host(host: &str) -> bool {
    let host = host.trim();
    let (name, port) = match host.find(']') {
        Some(end) => host.split_at(end + 1),
        None => host.split_at(host.find(':').unwrap_or(host.len())),
    };
    let port = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()));
    port && (name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]")
}

/// Whether `url` (`http://localhost:8080`) is an address of this computer.
pub(crate) fn is_local_url(url: &str) -> bool {
    url.split_once("://")
        .is_some_and(|(_, rest)| is_local_host(rest.split(['/', '?', '#', '\\']).next().unwrap_or("")))
}

/// Every address the request says it was sent to, by the browser (`Host`) or by proxies on the way.
fn asked_for_this_computer(headers: &HeaderMap) -> bool {
    let all = |name: &str, local: &dyn Fn(&str) -> bool| {
        headers
            .get_all(name)
            .iter()
            .all(|v| v.to_str().is_ok_and(|v| v.split(',').all(local)))
    };
    headers.contains_key(header::HOST)
        && all("host", &is_local_host)
        && all("x-forwarded-host", &is_local_host)
        && all("forwarded", &|hop| {
            hop.split(';')
                .filter_map(|pair| pair.split_once('='))
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case("host"))
                .all(|(_, v)| is_local_host(v.trim().trim_matches('"')))
        })
}

/// Whether a connection may come from this computer. In a container, this computer has an address of a private network, so
/// only what is surely elsewhere is ruled out: with a port open to the internet, anyone could write `Host: localhost`.
fn may_be_near(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        // 198.18.0.0/15 is where OrbStack puts containers.
        IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || matches!(ip.octets(), [198, 18..=19, ..])
        }
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Whether a request was sent to hazel on this computer, as far as can be told. Without [`ConnectInfo`], which a host app
/// may leave out, the headers alone decide.
pub(crate) fn is_from_here(parts: &Parts) -> bool {
    asked_for_this_computer(&parts.headers)
        && parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .is_none_or(|ConnectInfo(from)| may_be_near(from.ip()))
}

/// Whether another website sent the browser here. It must not sign anyone in, even to their own hazel.
#[cfg(feature = "oidc")]
pub(crate) fn sent_by_another_site(headers: &HeaderMap) -> bool {
    headers.get("sec-fetch-site").is_some_and(|v| v == "cross-site")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_addresses() {
        for url in [
            "http://localhost:8080",
            "http://LOCALHOST",
            "https://localhost/cms",
            "http://127.0.0.1:5173/",
            "http://[::1]:8080",
        ] {
            assert!(is_local_url(url), "{url}");
        }
        for url in [
            "",
            "localhost",
            "https://cms.example.com",
            "http://localhost.example.com",
            "http://localhost@example.com",
            "http://localhost:x@example.com",
            "http://example.com/?http://localhost",
            "http://192.168.1.5:8080",
            "http://0.0.0.0:8080",
            "http://[::1].example.com",
        ] {
            assert!(!is_local_url(url), "{url}");
        }
    }

    #[test]
    fn requests() {
        let here = |headers: &[(&str, &str)], from: Option<&str>| {
            let mut req = http::Request::builder();
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let mut parts = req.body(()).unwrap().into_parts().0;
            if let Some(ip) = from {
                parts
                    .extensions
                    .insert(ConnectInfo(SocketAddr::new(ip.parse().unwrap(), 50_000)));
            }
            is_from_here(&parts)
        };
        let local = ("host", "localhost:5173");
        assert!(here(&[local], None));
        for ip in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "172.17.0.1",
            "192.168.65.1",
            "198.19.249.3",
            "fd00::1",
        ] {
            assert!(here(&[local], Some(ip)), "{ip}");
        }
        for ip in ["203.0.113.9", "::ffff:203.0.113.9", "2001:db8::1", "172.32.0.1"] {
            assert!(!here(&[local], Some(ip)), "{ip}");
        }
        assert!(here(&[local, ("x-forwarded-host", "localhost:5173")], None));
        assert!(here(
            &[local, ("forwarded", "for=127.0.0.1;host=\"localhost:5173\"")],
            None
        ));
        for bad in [
            &[][..],
            &[("host", "cms.example.com")],
            &[local, ("host", "cms.example.com")],
            &[local, ("x-forwarded-host", "cms.example.com")],
            &[local, ("x-forwarded-host", "localhost, cms.example.com")],
            &[
                local,
                ("x-forwarded-host", "localhost"),
                ("x-forwarded-host", "cms.example.com"),
            ],
            &[
                local,
                ("forwarded", "host=localhost, for=10.0.0.1;Host=cms.example.com"),
            ],
        ] {
            assert!(!here(bad, None), "{bad:?}");
        }
    }
}
