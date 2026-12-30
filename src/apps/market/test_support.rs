//! In-memory tar fixtures and a loopback TLS origin using the real download
//! policy. The client trusts only the extra test certificate for this server.
use super::{download, Builtin, Files};
use flate2::{write::GzEncoder, Compression};
use std::sync::Arc;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::mpsc,
};

pub fn source(id: &str, body: &str) -> Files {
    let source = serde_json::json!({"id":id,"format":1,"name":{"zh":"社区","en":"Community"}});
    let app = Builtin::get("apps/github/app.json")
        .unwrap()
        .data
        .into_owned();
    let manifest = String::from_utf8(app)
        .unwrap()
        .replace("github.com", "example.test");
    let raw = format!("---\nname: guide\ndescription: Test\n---\n{body}\n");
    Files::from([
        ("market.json".into(), source.to_string().into_bytes()),
        ("apps/github/app.json".into(), manifest.into_bytes()),
        ("apps/github/skills/guide/SKILL.md".into(), raw.into_bytes()),
    ])
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut out = GzEncoder::new(Vec::new(), Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}

pub fn header(path: &[u8], kind: tar::EntryType, size: u64) -> tar::Header {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_size(size);
    header.set_mode(0o644);
    header.as_mut_bytes()[..path.len()].copy_from_slice(path);
    header.set_cksum();
    header
}

pub fn pack(files: &Files, extra: &[(&[u8], tar::EntryType)]) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, content) in files {
        tar.append(
            &header(
                name.as_bytes(),
                tar::EntryType::Regular,
                content.len() as u64,
            ),
            content.as_slice(),
        )
        .unwrap();
    }
    for (name, kind) in extra {
        tar.append(&header(name, *kind, 0), std::io::empty())
            .unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

pub fn archive(id: &str, body: &str) -> Vec<u8> {
    pack(&source(id, body), &[])
}

pub struct Server {
    pub url: String,
    pub client: reqwest::Client,
    pub requests: mpsc::UnboundedReceiver<String>,
    replies: mpsc::UnboundedSender<(String, Vec<u8>)>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub async fn new() -> Self {
        let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert = certificate.cert.der().clone();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(certificate.key_pair.serialize_der())
                .into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let client = download::client()
            .no_proxy()
            .add_root_certificate(reqwest::Certificate::from_der(&cert).unwrap())
            .build()
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("https://{}/market.tgz", listener.local_addr().unwrap());
        let (replies, mut pending) = mpsc::unbounded_channel::<(String, Vec<u8>)>();
        let (received, requests) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(acceptor.accept(socket).await.unwrap());
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    if socket.read_line(&mut request).await.unwrap() == 0 {
                        return;
                    }
                }
                received.send(request).unwrap();
                let Some((status, body)) = pending.recv().await else {
                    return;
                };
                let headers = format!("HTTP/1.1 {status}\r\nConnection: close\r\n\r\n");
                let _ = socket.write_all(headers.as_bytes()).await;
                let _ = socket.write_all(&body).await;
                let _ = socket.shutdown().await;
            }
        });
        Self {
            url,
            client,
            requests,
            replies,
            task,
        }
    }

    pub fn reply(&self, headers: &str, body: Vec<u8>) {
        self.replies.send((headers.to_owned(), body)).unwrap();
    }

    pub fn ok(&self, body: Vec<u8>) {
        self.reply(
            &format!("200 OK\r\nContent-Length: {}\r\nETag: \"test\"", body.len()),
            body,
        );
    }
}
