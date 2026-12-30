use super::{archive, https_host, Catalog};
use crate::apps::error::ApiError;
use hyper_util::client::proxy::matcher::Matcher;
use reqwest::{header, redirect, Response, StatusCode, Url};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::time::timeout;

const TIMEOUT: Duration = Duration::from_secs(30);

fn bad_url() -> ApiError {
    ApiError::new(
        "market_url",
        "Enter an HTTPS repository or .tar.gz / .tgz address without credentials",
    )
}

pub(super) fn address(input: &str) -> Result<Url, ApiError> {
    https_host(input).map_err(|_| bad_url())?;
    let url = Url::parse(input).map_err(|_| bad_url())?;
    if url.path().ends_with(".tar.gz") || url.path().ends_with(".tgz") {
        return Ok(url);
    }
    if url.port().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err(bad_url());
    }
    let host = url.host_str().ok_or_else(bad_url)?;
    let path = url.path().strip_prefix('/').ok_or_else(bad_url)?;
    let parts: Vec<_> = path.trim_end_matches('/').split('/').collect();
    let (owner, repo, branch) = match parts.as_slice() {
        [owner, repo] => (*owner, *repo, None),
        [owner, repo, "tree", branch @ ..] => (*owner, *repo, Some(branch.join("/"))),
        [owner, repo, "-", "tree", branch @ ..] if host == "gitlab.com" => {
            (*owner, *repo, Some(branch.join("/")))
        }
        _ => return Err(bad_url()),
    };
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty()
        || repo.is_empty()
        || branch
            .as_ref()
            .is_some_and(|b| b.split('/').any(str::is_empty))
    {
        return Err(bad_url());
    }
    let reference = branch.as_deref().unwrap_or("HEAD");
    let archive = match host {
        "github.com" => {
            let heads = if branch.is_some() { "refs/heads/" } else { "" };
            format!("https://codeload.github.com/{owner}/{repo}/tar.gz/{heads}{reference}")
        }
        "gitlab.com" => {
            let slug = reference.replace('/', "-");
            format!("https://gitlab.com/{owner}/{repo}/-/archive/{reference}/{repo}-{slug}.tar.gz")
        }
        "gitee.com" => {
            return Err(ApiError::new(
                "market_gitee",
                "Gitee only lets signed-in people download archives. Use GitHub, GitLab or a direct .tar.gz address.",
            ))
        }
        _ => return Err(bad_url()),
    };
    Url::parse(&archive).map_err(|_| bad_url())
}

fn unreachable() -> ApiError {
    ApiError::new(
        "market_unreachable",
        "Could not reach the source. Check the address and try again.",
    )
}

fn not_archive() -> ApiError {
    ApiError::new(
        "market_not_archive",
        "This address returned a web page, not an archive.",
    )
}

// Validate literals as well as DNS answers. A resolver alone would miss
// literals, and an automatic redirect could change the authority entirely.
fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !v4.is_private()
                && !v4.is_loopback()
                && !v4.is_link_local()
                && !v4.is_documentation()
                && a != 0
                && a < 224
                && !matches!(
                    (a, b, c),
                    (100, 64..=127, _) | (198, 18..=19, _) | (192, 0, 0) | (192, 88, 99)
                )
        }
        IpAddr::V6(v6) => {
            // Global unicast, excluding documentation and transition addresses.
            let [first, second, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&first)
                && !matches!(
                    (first, second),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

// Clash and sing-box use this range for synthetic DNS answers. It is
// still reserved when the URL itself contains an IP literal.
fn dns_answer(ip: IpAddr) -> bool {
    public(ip)
        || matches!(ip.to_canonical(), IpAddr::V4(v4) if matches!(v4.octets(), [198, 18..=19, ..]))
}

async fn lookup(host: &str, port: u16) -> Result<Vec<SocketAddr>, ApiError> {
    Ok(tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| unreachable())?
        .collect())
}

#[derive(Default, Clone, Debug)]
pub(in crate::apps) struct Client {
    #[cfg(test)]
    pub(super) fixture: Option<(SocketAddr, reqwest::Certificate)>,
}

impl Client {
    async fn send(&self, url: Url, etag: Option<&str>) -> Result<Response, ApiError> {
        // Use the same environment and NO_PROXY matcher as reqwest.
        self.send_with(url, etag, &Matcher::from_system(), lookup)
            .await
    }

    async fn send_with(
        &self,
        mut url: Url,
        etag: Option<&str>,
        proxies: &Matcher,
        resolve: impl AsyncFn(&str, u16) -> Result<Vec<SocketAddr>, ApiError>,
    ) -> Result<Response, ApiError> {
        let origin = url.origin();
        for hop in 0..=5 {
            https_host(url.as_str()).map_err(|_| unreachable())?;
            let host = url.host_str().ok_or_else(bad_url)?.trim_matches(['[', ']']);
            let port = url.port_or_known_default().ok_or_else(bad_url)?;
            let mut builder = reqwest::Client::builder()
                .user_agent("ivnc-market")
                .https_only(true)
                .referer(false)
                .redirect(redirect::Policy::none());
            if let Ok(ip) = host.parse::<IpAddr>() {
                let allowed = public(ip);
                #[cfg(test)]
                let allowed = allowed
                    || self
                        .fixture
                        .as_ref()
                        .is_some_and(|(addr, _)| *addr == SocketAddr::new(ip, port));
                if !allowed {
                    return Err(unreachable());
                }
            } else {
                let name = host.trim_end_matches('.');
                if name == "localhost" || name.ends_with(".localhost") {
                    return Err(unreachable());
                }
                let dst = url.as_str().parse().map_err(|_| unreachable())?;
                // Only direct connections need local DNS. Pin all the checked
                // answers so a second lookup cannot change the destination.
                if proxies.intercept(&dst).is_none() {
                    let addrs = resolve(host, port).await?;
                    if addrs.is_empty() || !addrs.iter().all(|a| dns_answer(a.ip())) {
                        return Err(unreachable());
                    }
                    builder = builder.no_proxy().resolve_to_addrs(host, &addrs);
                }
            }
            let target = url.clone();
            #[cfg(test)]
            let target = if let Some((addr, cert)) = &self.fixture {
                // Serve simulated DNS and proxy routes on the loopback TLS server only.
                builder = builder.no_proxy().add_root_certificate(cert.clone());
                let mut target = target;
                target.set_ip_host(addr.ip()).map_err(|_| unreachable())?;
                target
                    .set_port(Some(addr.port()))
                    .map_err(|_| unreachable())?;
                target
            } else {
                target
            };
            let client = builder.build().map_err(|_| unreachable())?;
            let mut request = client.get(target);
            if let Some(value) = etag.filter(|_| url.origin() == origin) {
                request = request.header(header::IF_NONE_MATCH, value);
            }
            let response = request.send().await.map_err(|_| unreachable())?;
            if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            let location = response
                .headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(unreachable)?;
            // Url::join normalizes an empty user field away. Check the
            // original authority too, including scheme-relative redirects.
            let authority = location
                .strip_prefix("//")
                .or_else(|| location.split_once("://").map(|(_, rest)| rest))
                .and_then(|rest| rest.split(['/', '?', '#']).next());
            if hop == 5
                || authority.is_some_and(|s| s.is_empty() || s.contains('@'))
                || location
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
            {
                return Err(unreachable());
            }
            url = url.join(location).map_err(|_| unreachable())?;
        }
        Err(unreachable())
    }
}

pub(super) struct Download {
    pub bytes: Vec<u8>,
    pub catalog: Catalog,
    pub etag: Option<String>,
}

// A 304 is meaningful only when the caller already has a validated copy.
pub(super) async fn fetch(
    client: &Client,
    input: &str,
    etag: Option<&str>,
) -> Result<Option<Download>, ApiError> {
    timeout(TIMEOUT, fetch_source(client, input, etag))
        .await
        .map_err(|_| unreachable())?
}

async fn fetch_source(
    client: &Client,
    input: &str,
    etag: Option<&str>,
) -> Result<Option<Download>, ApiError> {
    let mut response = client.send(address(input)?, etag).await?;
    match response.status() {
        StatusCode::NOT_MODIFIED if etag.is_some() => return Ok(None),
        StatusCode::OK => {}
        status => return Err(unreachable().param("status", status.as_u16())),
    }
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
    {
        return Err(not_archive());
    }
    if response
        .content_length()
        .is_some_and(|n| n > archive::COMPRESSED)
    {
        return Err(archive::too_large());
    }
    let etag = response
        .headers()
        .get(header::ETAG)
        .and_then(|s| s.to_str().ok())
        .map(str::to_owned);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
        if bytes.len().saturating_add(chunk.len()) > archive::COMPRESSED as usize {
            return Err(archive::too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.trim_ascii_start().starts_with(b"<") {
        return Err(not_archive());
    }
    tokio::task::spawn_blocking(move || {
        let catalog = archive::parse(&bytes)?;
        Ok(Some(Download {
            bytes,
            catalog,
            etag,
        }))
    })
    .await
    .map_err(|_| ApiError::new("market_invalid", "Could not read the archive"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::market::test_support::{archive as sample, Server};

    #[test]
    fn only_dns_answers_can_use_fake_ips() {
        for addr in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "0.0.0.0",
            "100.100.100.100",
            "192.0.2.1",
            "224.0.0.1",
            "::ffff:192.168.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "2001:db8::1",
        ] {
            let ip = addr.parse().unwrap();
            assert!(!public(ip) && !dns_answer(ip), "{addr}");
        }
        for addr in ["198.18.0.0", "198.19.255.255", "::ffff:198.18.0.1"] {
            let ip = addr.parse().unwrap();
            assert!(!public(ip) && dns_answer(ip), "{addr}");
        }
        for addr in ["8.8.8.8", "2606:4700:4700::1111"] {
            let ip = addr.parse().unwrap();
            assert!(public(ip) && dns_answer(ip), "{addr}");
        }
    }

    #[tokio::test]
    async fn redirects_switch_between_proxy_dns_and_direct_fake_ip_answers() {
        let mut server = Server::new().await;
        let proxies = Matcher::builder()
            .https("http://proxy.test:3128")
            .no(".direct.test")
            .build();
        for location in [
            "https://one.direct.test:8443/source",
            "https://cdn.test/file",
            "https://two.direct.test/source.tgz",
        ] {
            server.reply(&format!("302 Found\r\nLocation: {location}"), vec![]);
        }
        server.ok(b"ok".to_vec());
        let calls = std::cell::RefCell::new(Vec::new());
        let resolve = async |host: &str, port: u16| {
            calls.borrow_mut().push((host.to_owned(), port));
            let ip = match host {
                "one.direct.test" => "198.18.0.0",
                "two.direct.test" => "198.19.255.255",
                _ => panic!("unexpected local lookup of {host}"),
            };
            Ok(vec![SocketAddr::new(ip.parse().unwrap(), port)])
        };
        let url = Url::parse("https://unresolvable.invalid/market.tgz").unwrap();
        let response = server
            .client
            .send_with(url, Some("\"test\""), &proxies, resolve)
            .await
            .unwrap();
        assert_eq!(response.text().await.unwrap(), "ok");
        for hop in 0..4 {
            let request = server.requests.try_recv().unwrap();
            assert_eq!(request.contains("if-none-match"), hop == 0);
        }
        assert_eq!(
            calls.into_inner(),
            [
                ("one.direct.test".to_owned(), 8443),
                ("two.direct.test".to_owned(), 443)
            ]
        );
    }

    #[tokio::test]
    async fn proxy_never_allows_localhost_or_reserved_literals_even_after_redirect() {
        let proxies = Matcher::builder().all("http://proxy.test:3128").build();
        for host in [
            "localhost",
            "LOCALHOST.",
            "app.localhost",
            "127.0.0.1",
            "10.0.0.1",
            "[::1]",
            "[::ffff:192.168.0.1]",
            "198.18.0.1",
            "198.19.255.255",
            "[::ffff:198.18.0.2]",
        ] {
            let server = Server::new().await;
            let blocked = Url::parse(&format!("https://{host}/file")).unwrap();
            let from = Url::parse("https://unresolvable.invalid/start").unwrap();
            server.reply(&format!("302 Found\r\nLocation: {blocked}"), vec![]);
            server.ok(vec![]);
            for url in [blocked, from] {
                let result = server
                    .client
                    .send_with(url, None, &proxies, async |_, _| {
                        panic!("unexpected local DNS")
                    })
                    .await;
                assert_eq!(result.unwrap_err().code, "market_unreachable", "{host}");
            }
            assert_eq!(server.requests.len(), 1, "{host}");
        }
    }

    #[tokio::test]
    async fn no_proxy_checks_every_dns_answer_including_after_redirect() {
        let server = Server::new().await;
        let proxies = Matcher::builder()
            .all("http://proxy.test:3128")
            .no("*")
            .build();
        let url = Url::parse("https://start.test/file").unwrap();
        server.reply("302 Found\r\nLocation: https://other.test/file", vec![]);
        server.ok(vec![]);
        let result = server
            .client
            .send_with(url.clone(), None, &proxies, async |_, _| Ok(vec![]))
            .await;
        assert_eq!(result.unwrap_err().code, "market_unreachable");
        assert!(server.requests.is_empty());

        let result = server
            .client
            .send_with(url, None, &proxies, async |host, _| {
                let mut addrs = vec!["198.18.1.2:443".parse().unwrap()];
                if host == "other.test" {
                    addrs.push("192.168.1.1:443".parse().unwrap());
                }
                Ok(addrs)
            })
            .await;
        assert_eq!(result.unwrap_err().code, "market_unreachable");
        assert_eq!(server.requests.len(), 1);
    }

    #[test]
    fn maps_repository_and_archive_addresses_only() {
        for (input, output) in [
            ("github.com/a/b", "codeload.github.com/a/b/tar.gz/HEAD"),
            ("github.com/a/b.git/", "codeload.github.com/a/b/tar.gz/HEAD"),
            (
                "github.com/a/b/tree/feat/one",
                "codeload.github.com/a/b/tar.gz/refs/heads/feat/one",
            ),
            (
                "gitlab.com/a/b",
                "gitlab.com/a/b/-/archive/HEAD/b-HEAD.tar.gz",
            ),
            (
                "gitlab.com/a/b/tree/dev",
                "gitlab.com/a/b/-/archive/dev/b-dev.tar.gz",
            ),
            (
                "gitlab.com/a/b/-/tree/main",
                "gitlab.com/a/b/-/archive/main/b-main.tar.gz",
            ),
            ("host.test:8800/one.tgz", "host.test:8800/one.tgz"),
            (
                "github.com/a/b/archive/main.tar.gz",
                "github.com/a/b/archive/main.tar.gz",
            ),
        ] {
            assert_eq!(
                address(&format!("https://{input}")).unwrap().as_str(),
                format!("https://{output}")
            );
        }
        for input in [
            "https://github.com",
            "https://host.test/",
            "https://gitlab.com///",
            "https://github.com/a/..",
            "http://github.com/a/b",
            "https://a:b@github.com/a/b",
            "https://@host/a.tgz",
            "https://user@host/a.tar.gz",
            "ftp://host/a.tgz",
            "https://host/a.zip",
            "https://host/a/b",
            "https://github.com/a/b/tree/",
            "https://github.com/a/b/files",
            "https://github.com/a",
            "https://bad\n.example/a.tgz",
            "https://a\\b/a.tgz",
            "https://github.com.evil/a/b",
        ] {
            assert_eq!(address(input).unwrap_err().code, "market_url", "{input:?}");
        }
    }

    #[test]
    fn gitee_repositories_require_sign_in() {
        for input in ["https://gitee.com/a/b", "https://gitee.com/a/b/tree/stable"] {
            let error = address(input).unwrap_err();
            assert_eq!(error.code, "market_gitee");
            assert_eq!(
                error.message,
                "Gitee only lets signed-in people download archives. Use GitHub, GitLab or a direct .tar.gz address."
            );
        }
    }

    #[tokio::test]
    async fn detects_web_pages_by_content_type_or_body() {
        let server = Server::new().await;
        for (headers, body) in [
            (
                "200 OK\r\nContent-Type: Text/HTML; charset=utf-8",
                "Sign in",
            ),
            ("200 OK", "<!DOCTYPE html>"),
            (
                "200 OK\r\nContent-Type: application/octet-stream",
                " \n<html>",
            ),
        ] {
            server.reply(headers, body.as_bytes().to_vec());
            let error = fetch(&server.client, &server.url, None)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code, "market_not_archive");
            assert_eq!(
                error.message,
                "This address returned a web page, not an archive."
            );
        }
    }

    #[tokio::test]
    async fn five_redirects_only_and_no_downgrades_or_credentials() {
        let mut server = Server::new().await;
        let blocked = [
            "http://127.0.0.1/market.tgz",
            "https://user@127.0.0.1/file.tgz",
            "https://@8.8.8.8/file.tgz",
            "//@8.8.8.8/file.tgz",
        ];
        for end in blocked {
            server.reply(&format!("302 Found\r\nLocation: {end}"), vec![]);
            assert!(fetch(&server.client, &server.url, None).await.is_err());
        }
        for n in [5, 6] {
            for step in 0..n {
                server.reply(&format!("302 Found\r\nLocation: /step{step}"), vec![]);
            }
            if n == 5 {
                server.ok(sample("demo", "test"));
            }
            assert_eq!(
                fetch(&server.client, &server.url, None).await.is_ok(),
                n == 5
            );
        }
        let mut count = 0;
        while server.requests.try_recv().is_ok() {
            count += 1;
        }
        assert_eq!(count, blocked.len() + 6 + 6);
    }

    #[tokio::test]
    async fn enforces_declared_and_streaming_length_and_total_deadline() {
        let mut server = Server::new().await;
        server.reply("200 OK\r\nContent-Length: 10485761", vec![]);
        server.reply("200 OK", vec![0; 10485761]);
        for _ in 0..2 {
            let error = fetch(&server.client, &server.url, None)
                .await
                .err()
                .unwrap();
            assert_eq!(error.code, "market_too_large");
            server.requests.recv().await.unwrap();
        }
        let client = server.client.clone();
        let url = server.url.clone();
        let request = tokio::spawn(async move { fetch(&client, &url, None).await });
        server.requests.recv().await.unwrap();
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(29)).await;
        assert!(!request.is_finished());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(
            request.await.unwrap().err().unwrap().code,
            "market_unreachable"
        );
    }
}
