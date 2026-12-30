use super::{archive, https_host, Catalog};
use crate::apps::error::ApiError;
use reqwest::{header, redirect, Client, ClientBuilder, StatusCode, Url};
use std::time::Duration;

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

pub(super) fn client() -> ClientBuilder {
    // Use reqwest's server proxy settings (including NO_PROXY) like the updater.
    Client::builder()
        .user_agent("ivnc-market")
        .timeout(TIMEOUT)
        .https_only(true)
        .referer(false)
        .redirect(redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
                attempt.error("Expected HTTPS without credentials")
            } else {
                redirect::Policy::limited(5).redirect(attempt)
            }
        }))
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
    let mut request = client.get(address(input)?);
    if let Some(value) = etag {
        request = request.header(header::IF_NONE_MATCH, value);
    }
    let mut response = request.send().await.map_err(|_| unreachable())?;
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
        for end in [
            "http://127.0.0.1/market.tgz",
            "https://user@127.0.0.1/file.tgz",
        ] {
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
        assert_eq!(count, 2 + 6 + 6);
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
