//! Embedded web assets using rust-embed.

use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{write::GzEncoder, Compression};
use rust_embed::RustEmbed;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashMap,
    io::Write,
    sync::{Arc, LazyLock, Mutex},
};
use tokio::sync::OnceCell;

#[derive(RustEmbed)]
#[folder = "web/ivnc/dist"]
pub struct WebAssets;

/// Only static file handlers can opt out of the auth layer's no-store.
#[derive(Clone)]
pub(super) struct StaticAsset;

pub(super) const IMMUTABLE: &str = "private, max-age=31536000, immutable";

// Vite's [hash] is eight base64url characters, including possible '-'s.
// Limit root matches to build entries (e.g. advanced-settings.js is plain).
pub(crate) fn hashed_asset(path: &str) -> Option<&str> {
    let path = path.trim_start_matches('/');
    let (stem, ext) = path.rsplit_once('.')?;
    let (name, hash) = stem.split_at_checked(stem.len().checked_sub(8)?)?;
    let name = name.strip_suffix('-')?;
    if ext == "html"
        || !hash
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    if name.starts_with("assets/")
        || (ext == "js"
            && matches!(
                name,
                "main" | "ivnc-core" | "login" | "auth-client" | "console" | "settings" | "ai"
            ))
    {
        Some(name)
    } else {
        None
    }
}

pub fn has_embedded_assets() -> bool {
    WebAssets::get("index.html").is_some()
}

/// Identify the UI independently of the backend build and HTTP encoding.
pub(super) fn ui_version() -> &'static str {
    static VERSION: LazyLock<String> = LazyLock::new(|| {
        let mut paths: Vec<_> = WebAssets::iter().collect();
        paths.sort_unstable();
        let mut digest = Sha256::new();
        for path in paths {
            if let Some(file) = WebAssets::get(&path) {
                digest.update(path.as_bytes());
                digest.update([0]);
                digest.update(file.metadata.sha256_hash());
            }
        }
        format!("{:x}", digest.finalize())[..16].to_owned()
    });
    &VERSION
}

#[derive(Clone)]
struct Representation {
    bytes: Bytes,
    hash: [u8; 32],
}

impl Representation {
    async fn gzip(self) -> Self {
        // Debug builds can replace a file at the same path. Key by content,
        // and keep the map unlocked while the first request compresses it.
        type Cache = HashMap<[u8; 32], Arc<OnceCell<Representation>>>;
        static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
        let entry = CACHE.lock().unwrap().entry(self.hash).or_default().clone();
        entry
            .get_or_init(|| async move {
                tokio::task::spawn_blocking(move || {
                    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
                    encoder.write_all(&self.bytes).unwrap();
                    let bytes = Bytes::from(encoder.finish().unwrap());
                    let hash = Sha256::digest(&bytes).into();
                    Self { bytes, hash }
                })
                .await
                .unwrap()
            })
            .await
            .clone()
    }
}

/// Prefer gzip on equal weights. Explicit codings override a wildcard.
fn negotiate_gzip(headers: &HeaderMap, compressible: bool) -> Option<bool> {
    let (mut gzip, mut identity, mut wildcard) = (None, None, None);
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else { continue };
        for item in value.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap().trim();
            let weight = parts.next().map_or(1.0, |param| {
                param
                    .split_once('=')
                    .filter(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
                    .and_then(|(_, n)| n.trim().parse::<f32>().ok())
                    .filter(|n| (0.0..=1.0).contains(n))
                    .unwrap_or(0.0)
            });
            if coding.eq_ignore_ascii_case("gzip") || coding.eq_ignore_ascii_case("x-gzip") {
                gzip = Some(weight);
            } else if coding.eq_ignore_ascii_case("identity") {
                identity = Some(weight);
            } else if coding == "*" {
                wildcard = Some(weight);
            }
        }
    }
    let gzip = gzip.or(wildcard).unwrap_or(0.0);
    if compressible && gzip > 0.0 && gzip >= identity.unwrap_or(0.0) {
        Some(true)
    } else if identity.or(wildcard) == Some(0.0) {
        None
    } else {
        Some(false)
    }
}

fn matches_etag(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(header::IF_NONE_MATCH).iter().any(|value| {
        value.to_str().is_ok_and(|list| {
            list.split(',').any(|tag| {
                let tag = tag.trim();
                tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
            })
        })
    })
}

pub async fn get_embedded_file(path: &str, headers: &HeaderMap) -> Response {
    let path = path.trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let Some(file) = WebAssets::get(path) else {
        return super::auth::no_store((StatusCode::NOT_FOUND, "Not found").into_response());
    };
    let content = Representation {
        hash: file.metadata.sha256_hash(),
        bytes: match file.data {
            Cow::Borrowed(bytes) => Bytes::from_static(bytes),
            Cow::Owned(bytes) => Bytes::from(bytes),
        },
    };
    serve(path, headers, content).await
}

async fn serve(path: &str, headers: &HeaderMap, content: Representation) -> Response {
    let ext = path.rsplit('.').next().unwrap_or_default();
    let compressible = matches!(
        ext,
        "js" | "mjs" | "css" | "html" | "json" | "svg" | "wasm" | "bin" | "yaml"
    );
    let Some(gzip) = negotiate_gzip(headers, compressible) else {
        return (
            StatusCode::NOT_ACCEPTABLE,
            [(header::VARY, "Accept-Encoding")],
        )
            .into_response();
    };
    let mut builder = Response::builder()
        .header(
            header::CONTENT_TYPE,
            mime_guess::from_path(path).first_or_octet_stream().as_ref(),
        )
        .header(header::VARY, "Accept-Encoding");
    let content = if gzip {
        builder = builder.header(header::CONTENT_ENCODING, "gzip");
        content.gzip().await
    } else {
        content
    };
    if ext == "html" || path == "sw.js" {
        builder = builder.header(header::CACHE_CONTROL, "no-store, max-age=0");
    } else {
        let policy = if hashed_asset(path).is_some() {
            IMMUTABLE
        } else {
            "private, no-cache"
        };
        let etag = format!("\"{}\"", STANDARD.encode(content.hash));
        builder = builder
            .extension(StaticAsset)
            .header(header::CACHE_CONTROL, policy)
            .header(header::ETAG, &etag);
        if matches_etag(headers, &etag) {
            return builder
                .status(StatusCode::NOT_MODIFIED)
                .body(Body::empty())
                .unwrap();
        }
    }
    builder.body(Body::from(content.bytes)).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use flate2::read::GzDecoder;
    use std::io::Read;

    fn content(bytes: &'static [u8]) -> Representation {
        Representation {
            bytes: Bytes::from_static(bytes),
            hash: Sha256::digest(bytes).into(),
        }
    }

    #[test]
    fn accept_encoding_respects_weight_and_exclusions() {
        let mut headers = HeaderMap::new();
        assert_eq!(negotiate_gzip(&headers, true), Some(false));
        for (accept, expected) in [
            ("gzip, deflate, br", Some(true)),
            ("br, GZip ; Q=0.5", Some(true)),
            ("br, *;q=0.7", Some(true)),
            ("gzip;q=0, *;q=1", Some(false)),
            ("gzip;q=0.2, identity;q=0.8", Some(false)),
            ("br", Some(false)),
            ("*;q=0", None),
            ("identity;q=0, gzip;q=0", None),
        ] {
            headers.insert(header::ACCEPT_ENCODING, accept.parse().unwrap());
            assert_eq!(negotiate_gzip(&headers, true), expected, "{accept}");
        }
    }

    #[tokio::test]
    async fn only_content_named_files_are_immutable() {
        for path in [
            "assets/core-X-y_z123.js",
            "assets/console-Abcdefg-.css",
            "login-_1234567.js",
        ] {
            let response = serve(path, &HeaderMap::new(), content(b"file")).await;
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                IMMUTABLE,
                "{path}"
            );
        }
        for path in [
            "advanced-settings.js",
            "assets/plain.js",
            "rime/pinyin-worker.js",
            "rime/precompiled/luna_pinyin.table.bin",
            "rime/precompiled/default.yaml",
            "auth-client.js",
        ] {
            let response = serve(path, &HeaderMap::new(), content(b"file")).await;
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "private, no-cache",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn revalidate_the_selected_representation_and_detect_upgrades() {
        for path in [
            "core.js",
            "rime/precompiled/luna_pinyin.table.bin",
            "rime/precompiled/luna_pinyin.prism.bin",
            "rime/precompiled/luna_pinyin.schema.yaml",
            "rime/precompiled/default.yaml",
        ] {
            check_revalidation(path).await;
        }
    }

    async fn check_revalidation(path: &str) {
        let original = content(b"export const version = 1;");
        let mut headers = HeaderMap::new();
        let plain = serve(path, &headers, original.clone()).await;
        let plain_tag = plain.headers()[header::ETAG].clone();
        assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
        assert_eq!(plain.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(
            to_bytes(plain.into_body(), 1024).await.unwrap(),
            original.bytes
        );

        headers.insert(header::IF_NONE_MATCH, plain_tag.clone());
        headers.insert(header::ACCEPT_ENCODING, "gzip".parse().unwrap());
        let compressed = serve(path, &headers, original.clone()).await;
        assert_eq!(compressed.status(), StatusCode::OK);
        assert_eq!(compressed.headers()[header::CONTENT_ENCODING], "gzip");
        let tag = compressed.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_string();
        assert!(tag.starts_with('"') && tag.ends_with('"'));
        assert_ne!(plain_tag, tag);
        let body = to_bytes(compressed.into_body(), 1024).await.unwrap();
        let mut decoded = Vec::new();
        GzDecoder::new(&body[..]).read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, original.bytes);
        assert_eq!(body.as_ptr(), original.clone().gzip().await.bytes.as_ptr());

        headers.insert(
            header::IF_NONE_MATCH,
            format!("\"other\", W/{tag}").parse().unwrap(),
        );
        let hit = serve(path, &headers, original).await;
        assert_eq!(hit.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(hit.headers()[header::ETAG], tag);
        assert_eq!(hit.headers()[header::VARY], "Accept-Encoding");
        assert!(to_bytes(hit.into_body(), 0).await.unwrap().is_empty());

        let upgraded = serve(path, &headers, content(b"export const version = 2;")).await;
        assert_eq!(upgraded.status(), StatusCode::OK);
        assert_ne!(upgraded.headers()[header::ETAG], tag);
    }
}
