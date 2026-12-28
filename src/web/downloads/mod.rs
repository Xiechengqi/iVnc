//! Native browser downloads. Small JSON documents take the usual bounded
//! relay path. File bodies are pulled only as fast as the next hop reads.
mod files;
mod http;
mod pacing;
mod watch;

pub(crate) use files::enabled;
pub(crate) use pacing::Connection;
pub(crate) use watch::{notice, Notices, Watch};

use self::http::{Selection, Version};
use super::{auth::AuthContext, SharedState};
use axum::{
    body::{Body, Bytes},
    extract::{Query, State},
    http::{header, HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs::File,
    future::Future,
    io,
    os::unix::fs::FileExt,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{sync::Semaphore, time::timeout};

pub const LIST: &str = "api/downloads";
pub const FILE: &str = "api/downloads/file";
const STALL: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    app: Option<String>,
    id: String,
}

fn target(uri: &Uri, scoped: bool) -> Option<(Target, String)> {
    let Query(target) = Query::<Target>::try_from_uri(uri).ok()?;
    if scoped && target.app.is_some() {
        return None;
    }
    let name = files::decode(&target.id)?;
    Some((target, name))
}

pub async fn list(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    uri: Uri,
) -> Response {
    if !enabled(&state) || uri.query().is_some() {
        return StatusCode::NOT_FOUND.into_response();
    }
    static LISTS: Semaphore = Semaphore::const_new(4);
    let Ok(permit) = LISTS.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    match auth
        .run(tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Json(files::Listing::read(
                &files::folders(&state),
                &state.downloads.writing(),
            ))
            .into_response()
        }))
        .await
    {
        Some(Ok(response)) => response,
        _ => StatusCode::GONE.into_response(),
    }
}

// Keep the permit and revocation listener until hyper drops the body,
// including while waiting for a paused receiver.
struct Transfer {
    listener: tokio::task::JoinHandle<()>,
    _server: tokio::sync::SemaphorePermit<'static>,
    _app: Option<tokio::sync::OwnedSemaphorePermit>,
    pacer: pacing::Pacer,
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

impl Transfer {
    fn start(
        app: Option<&str>,
        socket: Connection,
        cancel: impl Future<Output = ()> + Send + 'static,
    ) -> Option<Self> {
        static SERVER: Semaphore = Semaphore::const_new(16);
        static APPS: LazyLock<Mutex<HashMap<String, Arc<Semaphore>>>> =
            LazyLock::new(Default::default);
        let server = SERVER.try_acquire().ok()?;
        let slot = if let Some(id) = app {
            let mut apps = APPS.lock().unwrap();
            apps.retain(|_, slots| Arc::strong_count(slots) > 1);
            Some(
                apps.entry(id.to_owned())
                    .or_insert_with(|| Arc::new(Semaphore::new(4)))
                    .clone()
                    .try_acquire_owned()
                    .ok()?,
            )
        } else {
            None
        };
        let pacer = pacing::Pacer::new(socket.clone());
        let listener = tokio::spawn(async move {
            cancel.await;
            socket.abort();
        });
        Some(Self {
            listener,
            _server: server,
            _app: slot,
            pacer,
        })
    }

    fn response(self, name: &str, method: Method, selected: Selection, source: Source) -> Response {
        let body = if method == Method::HEAD || selected.len == 0 {
            Body::empty()
        } else {
            let stream = Stream {
                transfer: self,
                source,
                offset: selected.start,
                remaining: selected.len,
                pending: Bytes::new(),
            };
            Body::from_stream(futures::stream::try_unfold(stream, Stream::next))
        };
        selected.response(name, body)
    }
}

enum Source {
    Disk(Disk),
    Relay(reqwest::Response),
}

struct Disk {
    file: Arc<File>,
    etag: String,
    spare: Spare,
}

impl Disk {
    fn new(file: File, etag: String) -> Self {
        Self {
            file: Arc::new(file),
            etag,
            spare: Spare::default(),
        }
    }
}

type Spare = Arc<Mutex<Vec<Vec<u8>>>>;

// Blocks come back once they are sent. Allocating each on another thread of
// the pool left tens of MB in the allocator.
struct Block {
    data: Vec<u8>,
    spare: Spare,
}

impl AsRef<[u8]> for Block {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        self.spare
            .lock()
            .unwrap()
            .push(std::mem::take(&mut self.data));
    }
}

struct Stream {
    transfer: Transfer,
    source: Source,
    offset: u64,
    remaining: u64,
    pending: Bytes,
}

impl Stream {
    async fn read(&mut self) -> io::Result<Bytes> {
        match &mut self.source {
            Source::Disk(disk) => {
                let file = disk.file.clone();
                let expected = disk.etag.clone();
                let spare = disk.spare.clone();
                let count = self.remaining.min(128 * 1024) as usize;
                let offset = self.offset;
                tokio::task::spawn_blocking(move || {
                    let data = spare.lock().unwrap().pop().unwrap_or_default();
                    let mut block = Block { data, spare };
                    block.data.resize(count, 0);
                    file.read_exact_at(&mut block.data, offset)?;
                    if files::etag(&file.metadata()?) != expected {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    Ok(Bytes::from_owner(block))
                })
                .await?
            }
            Source::Relay(upstream) => upstream
                .chunk()
                .await
                .map_err(io::Error::other)?
                .ok_or(io::ErrorKind::UnexpectedEof.into()),
        }
    }

    async fn next(mut self) -> io::Result<Option<(Bytes, Self)>> {
        if self.remaining == 0 {
            return Ok(None);
        }
        if self.pending.is_empty() {
            self.pending = timeout(STALL, self.read()).await??;
            if self.pending.is_empty() || self.pending.len() as u64 > self.remaining {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        // The sender may be waiting for space without making a socket
        // write that would report TCP_USER_TIMEOUT.
        let allowance = timeout(Duration::from_secs(60), self.transfer.pacer.allowance()).await?;
        let len = allowance.min(self.pending.len());
        let bytes = self.pending.split_to(len);
        self.remaining -= len as u64;
        self.offset += len as u64;
        self.transfer.pacer.sent(len);
        Ok(Some((bytes, self)))
    }
}

pub async fn file(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    Extension(socket): Extension<Connection>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    if !enabled(&state) {
        return Err(StatusCode::NOT_FOUND);
    }
    let (target, name) =
        target(&uri, crate::remote::worker::is_worker()).ok_or(StatusCode::NOT_FOUND)?;
    let transfer = Transfer::start(None, socket, async move { auth.cancelled().await })
        .ok_or(StatusCode::TOO_MANY_REQUESTS)?;
    let (name, file, meta) = tokio::task::spawn_blocking(move || {
        let folder = files::folders(&state)
            .into_iter()
            .find(|f| f.app == target.app)?;
        if state.downloads.writing().contains(&folder.path.join(&name)) {
            return None;
        }
        let dir = files::directory(&folder.path).ok()?;
        let (file, meta) = files::open(&dir, &name)?;
        Some((name, file, meta))
    })
    .await
    .ok()
    .flatten()
    .ok_or(StatusCode::NOT_FOUND)?;
    let etag = files::etag(&meta);
    let selected = Selection::new(
        Version {
            size: meta.len(),
            etag: etag.clone(),
        },
        &headers,
    );
    Ok(transfer.response(&name, method, selected, Source::Disk(Disk::new(file, etag))))
}

pub struct Relay {
    pub method: Method,
    pub uri: Uri,
    pub headers: HeaderMap,
    pub socket: Connection,
}

impl Relay {
    pub async fn send<F>(
        self,
        app: &str,
        request: impl FnOnce(Method, String, HeaderMap) -> F,
        cancel: impl Future<Output = ()> + Send + 'static,
    ) -> Result<Response, StatusCode>
    where
        F: Future<Output = Result<reqwest::Response, StatusCode>>,
    {
        let (target, name) = target(&self.uri, true).ok_or(StatusCode::NOT_FOUND)?;
        let transfer =
            Transfer::start(Some(app), self.socket, cancel).ok_or(StatusCode::TOO_MANY_REQUESTS)?;
        let mut forwarded = HeaderMap::new();
        for key in [header::RANGE, header::IF_RANGE] {
            for v in self.headers.get_all(&key) {
                forwarded.append(key.clone(), v.clone());
            }
        }
        let source = timeout(STALL, request(self.method.clone(), target.id, forwarded))
            .await
            .map_err(|_| StatusCode::GATEWAY_TIMEOUT)??;
        match source.status() {
            StatusCode::OK | StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE => {}
            StatusCode::NOT_FOUND
            | StatusCode::GONE
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN => return Err(source.status()),
            _ => return Err(StatusCode::BAD_GATEWAY),
        }
        let selected = Selection::upstream(source.status(), source.headers(), &self.headers)
            .ok_or(StatusCode::BAD_GATEWAY)?;
        Ok(transfer.response(&name, self.method, selected, Source::Relay(source)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use std::{
        fs,
        os::unix::{ffi::OsStrExt, fs::symlink},
        path::PathBuf,
    };
    use tokio::io::AsyncReadExt;

    pub(super) fn folder() -> files::Folder {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        files::Folder {
            path,
            app: None,
            label: None,
        }
    }

    #[test]
    fn ids_cannot_select_a_path_or_escape_an_app() {
        let scoped = |q: &str| target(&format!("/api/downloads/file?{q}").parse().unwrap(), true);
        for name in [
            "",
            "..",
            "a/b",
            "../a",
            "a\\b",
            "/etc/passwd",
            "bad\0name",
            ".hidden",
            "a.PART",
            "a.crdownload",
            "a.download",
            "a.partial",
        ] {
            let id = URL_SAFE_NO_PAD.encode(name);
            assert!(scoped(&format!("id={id}")).is_none(), "{name:?}");
        }
        let name = "中文 # %2F 😀.pdf";
        let id = URL_SAFE_NO_PAD.encode(name);
        assert_eq!(scoped(&format!("id={id}")).unwrap().1, name);
        for extra in [
            "&app=other",
            "&id=YQ",
            "&path=other",
            "%2Fb",
            "%00",
            "%252Fb",
        ] {
            assert!(scoped(&format!("id={id}{extra}")).is_none());
        }
        assert!(scoped("id=_w").is_none());
    }

    #[test]
    fn listing_and_open_use_the_same_rules_and_pin_the_directory() {
        let root = folder();
        let path = &root.path;
        fs::create_dir(path.join("sub")).unwrap();
        fs::write(path.join("good"), "original").unwrap();
        fs::write(path.join("empty"), "").unwrap();
        fs::write(path.join("growing.part"), "unfinished").unwrap();
        fs::write(path.join(std::ffi::OsStr::from_bytes(b"bad\xff")), "bad").unwrap();
        fs::write(path.join("hard"), "private").unwrap();
        fs::hard_link(path.join("hard"), path.join("link")).unwrap();
        symlink("good", path.join("soft")).unwrap();
        symlink("sub", path.join("alias")).unwrap();
        let fifo = std::ffi::CString::new(path.join("pipe").as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let dir = files::directory(path).unwrap();
        assert!(files::directory(&path.join("alias")).is_err());
        fs::create_dir(path.join("sub/Downloads")).unwrap();
        assert!(files::directory(&path.join("alias/Downloads")).is_ok());
        std::thread::sleep(files::QUIET + Duration::from_millis(50));
        fs::write(path.join("growing"), "not yet").unwrap();
        for name in [
            "growing",
            "soft",
            "hard",
            "link",
            "sub",
            "empty",
            "pipe",
            "growing.part",
            "../good",
        ] {
            assert!(files::open(&dir, name).is_none(), "{name}");
        }
        let list = serde_json::to_value(files::Listing::read(
            std::slice::from_ref(&root),
            &Default::default(),
        ))
        .unwrap();
        assert_eq!(list["folders"], true);
        assert_eq!(list["files"].as_array().unwrap().len(), 1);
        assert_eq!(list["files"][0]["name"], "good");
        let moved = path.with_extension("old");
        fs::rename(path, &moved).unwrap();
        fs::create_dir(path).unwrap();
        fs::write(path.join("good"), "replacement").unwrap();
        let (file, meta) = files::open(&dir, "good").unwrap();
        assert_eq!(std::io::read_to_string(file).unwrap(), "original");
        assert_ne!(
            files::etag(&meta),
            files::etag(&fs::metadata(path.join("good")).unwrap())
        );
        fs::remove_dir_all(moved).unwrap();
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn newest_two_hundred_across_all_folders() {
        let a = folder();
        let mut b = folder();
        b.app = Some("app".into());
        b.label = Some("Editor".into());
        for i in 0..405 {
            let f = File::create(a.path.join(i.to_string())).unwrap();
            f.set_len(10).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(i))
                .unwrap();
        }
        fs::write(b.path.join("last"), "new").unwrap();
        std::thread::sleep(files::QUIET + Duration::from_millis(50));
        let listing = serde_json::to_value(files::Listing::read(
            &[a.clone(), b.clone()],
            &Default::default(),
        ))
        .unwrap();
        assert_eq!(listing["files"].as_array().unwrap().len(), 200);
        assert_eq!(listing["files"][0]["label"], "Editor");
        assert_eq!(listing["files"][199]["name"], "206");
        assert_eq!(listing["truncated"], true);
        for root in [a, b] {
            fs::remove_dir_all(root.path).unwrap();
        }
    }

    async fn socket() -> (Connection, tokio::net::TcpStream) {
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::net::TcpStream::connect(tcp.local_addr().unwrap())
            .await
            .unwrap();
        let (server, peer) = tcp.accept().await.unwrap();
        (Connection::new(&server, peer).unwrap(), client)
    }

    #[tokio::test]
    async fn file_relay_streams_beyond_document_limit_and_checks_each_range() {
        const SIZE: u64 = 2 * 1024 * 1024;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let upstream = axum::Router::new().route(
            "/",
            axum::routing::get(|method: Method, headers: HeaderMap| async move {
                assert!(!headers.contains_key(header::COOKIE));
                assert!(!headers.contains_key(header::AUTHORIZATION));
                assert!(!headers.contains_key(header::ACCEPT_ENCODING));
                let selection = Selection::new(
                    Version {
                        size: SIZE,
                        etag: format!("\"{}\"", "a".repeat(64)),
                    },
                    &headers,
                );
                let body = if method == Method::HEAD {
                    Body::empty()
                } else {
                    Body::from(vec![b'x'; selection.len as usize])
                };
                let mut response = selection.response("untrusted.html", body);
                response
                    .headers_mut()
                    .insert(header::SET_COOKIE, "evil=1".parse().unwrap());
                response
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (method, range, status, len) in [
            (Method::HEAD, "", 200, SIZE),
            (Method::GET, "", 200, SIZE),
            (Method::GET, "bytes=-99", 206, 99),
            (Method::GET, "bytes=9999999-", 416, 0),
        ] {
            let (socket, _peer) = socket().await;
            let mut headers = HeaderMap::new();
            headers.insert(header::COOKIE, "private=1".parse().unwrap());
            headers.insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
            headers.insert(header::ACCEPT_ENCODING, "gzip".parse().unwrap());
            if !range.is_empty() {
                headers.insert(header::RANGE, range.parse().unwrap());
            }
            let relay = Relay {
                method: method.clone(),
                uri: "/api/downloads/file?id=YQ".parse().unwrap(),
                headers,
                socket,
            };
            let response = relay
                .send(
                    "app",
                    |method, id, headers| {
                        assert_eq!(id, "YQ");
                        let request = client.request(method, &url).headers(headers);
                        async move { Ok(request.send().await.unwrap()) }
                    },
                    std::future::pending(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::CONTENT_LENGTH], len.to_string());
            assert!(!response.headers().contains_key(header::SET_COOKIE));
            assert!(response.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .ends_with("''a"));
            let data = axum::body::to_bytes(response.into_body(), SIZE as usize)
                .await
                .unwrap();
            assert_eq!(
                data.len() as u64,
                if method == Method::HEAD { 0 } else { len }
            );
            assert!(data.iter().all(|b| *b == b'x'));
        }
        server.abort();
    }

    #[tokio::test]
    async fn revocation_closes_the_socket_even_when_the_body_is_not_polled() {
        let (connection, mut client) = socket().await;
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let _transfer = Transfer::start(None, connection, async move {
            let _ = rx.await;
        })
        .unwrap();
        tx.send(()).unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), client.read(&mut [0; 1]))
                .await
                .unwrap()
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn app_permits_last_until_drop() {
        let (connection, _) = socket().await;
        let start = || Transfer::start(Some("one"), connection.clone(), std::future::pending());
        let mut busy: Vec<_> = (0..4).map(|_| start().unwrap()).collect();
        assert!(start().is_none());
        assert!(Transfer::start(Some("two"), connection.clone(), std::future::pending()).is_some());
        busy.pop();
        assert!(start().is_some());
    }

    #[tokio::test]
    async fn large_offsets_and_short_or_changed_reads() {
        let path: PathBuf = folder().path;
        let name = path.join("large");
        let size = 5_u64 << 30;
        let file = File::create(&name).unwrap();
        file.set_len(size).unwrap();
        let (connection, _) = socket().await;
        for shrink in [false, true] {
            let input = File::open(&name).unwrap();
            let tag = files::etag(&input.metadata().unwrap());
            let transfer =
                Transfer::start(None, connection.clone(), std::future::pending()).unwrap();
            let stream = Stream {
                transfer,
                source: Source::Disk(Disk::new(input, tag)),
                offset: size - 256 * 1024,
                remaining: 256 * 1024,
                pending: Bytes::new(),
            };
            let (first, stream) = stream.next().await.unwrap().unwrap();
            assert_eq!(first.len(), 128 * 1024);
            let Source::Disk(disk) = &stream.source else {
                unreachable!()
            };
            assert!(disk.spare.lock().unwrap().is_empty());
            drop(first);
            assert_eq!(disk.spare.lock().unwrap().len(), 1);
            if shrink {
                file.set_len(1).unwrap();
            } else {
                tokio::time::sleep(Duration::from_millis(10)).await;
                file.write_all_at(b"x", size - 1).unwrap();
            }
            assert!(stream.next().await.is_err());
        }
        fs::remove_dir_all(path).unwrap();
    }
}
