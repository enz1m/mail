//! Resolve only the server origin. Mailbox names and OAuth parameters stay local.
use super::types::{MailFailure, MailFailureKind, MailResult};
use curl::easy::Easy;
use url::Url;

fn origin(endpoint: &str) -> Option<String> {
    let url = Url::parse(endpoint).ok()?;
    let host = url.host()?;
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    // Desktop manual settings publish the HTTPS proxy for CONNECT tunnels.
    Some(format!("https://{host}{port}/"))
}

fn lookup(uri: &str) -> Option<String> {
    let bus = zbus::blocking::connection::Builder::session()
        .ok()?
        .method_timeout(super::CONNECT_TIMEOUT)
        .build()
        .ok()?;
    let resolver = zbus::blocking::Proxy::new(
        &bus,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.ProxyResolver",
    )
    .ok()?;
    let routes: Vec<String> = resolver.call("Lookup", &(uri,)).ok()?;
    route(routes.first()?)
}

fn route(value: &str) -> Option<String> {
    if value == "direct://" {
        return Some(String::new());
    }
    let proxy = Url::parse(value).ok()?;
    if !matches!(proxy.scheme(), "http" | "https" | "socks5" | "socks5h")
        || proxy.host().is_none()
        || !proxy.username().is_empty()
        || proxy.password().is_some()
        || !matches!(proxy.path(), "" | "/")
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return None;
    }
    Some(value.replacen("socks5://", "socks5h://", 1))
}

pub(super) fn configure(easy: &mut Easy, endpoint: &str) -> MailResult<()> {
    let curl = super::transport::curl_failure;
    if std::env::var("GIO_USE_PROXY_RESOLVER").as_deref() == Ok("portal")
        || std::env::var_os("FLATPAK_ID").is_some()
    {
        let proxy = origin(endpoint)
            .and_then(|uri| lookup(&uri))
            .ok_or_else(|| {
                MailFailure::new(MailFailureKind::Network, "desktop proxy resolution failed")
            })?;
        easy.noproxy("").map_err(curl)?;
        easy.proxy(&proxy).map_err(curl)?;
    } else if let Ok(proxy) = std::env::var("https_proxy") {
        easy.proxy(&proxy).map_err(curl)?;
    }
    easy.http_proxy_tunnel(true).map_err(curl)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_server_is_shared_with_the_resolver() {
        assert_eq!(
            origin("imaps://alice@mail.example:993/private?x=1").as_deref(),
            Some("https://mail.example:993/")
        );
        assert_eq!(
            origin("https://[::1]/token?x=1").as_deref(),
            Some("https://[::1]/")
        );
    }
    #[test]
    fn unsupported_routes_do_not_fall_back_to_direct() {
        assert_eq!(route("direct://").as_deref(), Some(""));
        assert_eq!(
            route("http://proxy.example:8080").as_deref(),
            Some("http://proxy.example:8080")
        );
        assert_eq!(
            route("socks5://proxy.example:1080").as_deref(),
            Some("socks5h://proxy.example:1080")
        );
        assert!(route("file:///bad").is_none());
        assert!(route("http://user@proxy.example").is_none());
    }
}
