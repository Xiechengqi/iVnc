//! HTTP server with same-port ICE-TCP protocol splitting
//!
//! Provides health check endpoints, metrics, WebRTC signaling WebSocket,
//! and same-port HTTP + ICE-TCP multiplexing. Incoming TCP connections are
//! classified by peeking the first byte:
//! - ASCII letters (HTTP methods) → axum HTTP handler
//! - 0x00-0x03 (ICE) or 0x14-0x17 (DTLS) → WebRTC ICE-TCP session

#![allow(dead_code)]

use crate::web::auth::{self, AuthContext, TransportSecurity};
use crate::web::downloads;
use crate::web::embedded_assets::{
    get_embedded_file, has_embedded_assets, hashed_asset, ui_version,
};
use crate::web::github_update::{self, DownloadEvent, GithubProxy};
use crate::web::proxy_cookies::MiaoCookieScope;
use crate::web::shared::SharedState;
use axum::extract::Path;
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::ws::{Message as AxumWsMessage, WebSocket as AxumWebSocket},
    extract::{DefaultBodyLimit, Query, State, WebSocketUpgrade},
    http::{header, HeaderMap, Method, Request, StatusCode, Uri},
    middleware,
    response::{IntoResponse, Response},
    routing::{any, delete, get, post, put},
    Extension, Router,
};

use hyper_util::rt::TokioIo;
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;
#[cfg(feature = "tls")]
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tower::Service;
use tower_http::services::ServeDir;

use crate::apps::api::AppsState;
use crate::webrtc::SessionManager;

#[derive(Clone, Copy, Debug)]
pub(crate) struct HttpPeerAddr(pub SocketAddr);

/// Classify a TCP connection by its first bytes.
fn classify_first_bytes(buf: &[u8]) -> ConnectionType {
    if buf.is_empty() {
        return ConnectionType::Unknown;
    }
    if looks_like_http(buf) {
        return ConnectionType::Http;
    }
    let b0 = buf[0];
    // DTLS/TLS handshake record type (0x16) needs version disambiguation.
    if b0 == 0x16 {
        if buf.len() >= 2 {
            let b1 = buf[1];
            if b1 == 0x03 {
                return ConnectionType::Tls; // TLS record
            }
            if b1 == 0xFE {
                return ConnectionType::IceTcp; // DTLS record
            }
        }
        // Ambiguous: default to ICE/DTLS to avoid misrouting DTLS to HTTPS.
        return ConnectionType::IceTcp;
    }
    // ICE/DTLS record types (ChangeCipherSpec, Alert, Handshake, ApplicationData)
    if (0x00..=0x03).contains(&b0) || (0x14..=0x17).contains(&b0) {
        return ConnectionType::IceTcp;
    }
    ConnectionType::Unknown
}

fn looks_like_http(buf: &[u8]) -> bool {
    const METHODS: [&[u8]; 9] = [
        b"GET", b"POST", b"HEAD", b"PUT", b"PATCH", b"DELETE", b"OPTIONS", b"CONNECT", b"TRACE",
    ];
    if METHODS.iter().any(|m| buf.starts_with(m)) {
        return true;
    }
    // If we only have a few bytes, treat an initial ASCII letter as a partial HTTP method.
    buf.len() < 3 && buf.first().is_some_and(|b| b.is_ascii_alphabetic())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectionType {
    Http,
    IceTcp,
    Tls,
    Unknown,
}

/// Run the HTTP server with WebRTC signaling support and same-port ICE-TCP
pub async fn run_http_server_with_webrtc(
    listener: Option<std::net::TcpListener>,
    state: Arc<SharedState>,
    session_manager: Option<Arc<SessionManager>>,
    enable_tls: bool,
    apps_state: Option<Arc<AppsState>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = match listener {
        Some(listener) => TcpListener::from_std(listener)?,
        None if crate::remote::worker::is_worker() => {
            return Err("Missing worker HTTP listener".into())
        }
        None => {
            TcpListener::bind((state.config.http.host.as_str(), state.config.http.port)).await?
        }
    };
    // Opening an existing picture store sweeps orphaned crops even before
    // anyone opens the chat. Keep agent storage lazy on a fresh installation.
    if state.config.agent.enabled && !crate::remote::worker::is_worker() {
        let shared = state.clone();
        tokio::task::spawn_blocking(move || {
            if crate::paths::ivnc_home()
                .join(crate::agent::store::PICTURE_DIR)
                .is_dir()
                || crate::paths::ivnc_home().join("agent.db").is_file()
            {
                if shared.agent_store().is_ok_and(|store| {
                    store.has_im_link().unwrap_or(false)
                        || store.has_schedule_work().unwrap_or(false)
                }) {
                    let _ = shared.agent_service();
                }
            }
        });
    }
    let app = http_router(state.clone(), session_manager.as_ref(), apps_state);
    // Start IPv4 fetching task
    let ipv4_state = state.clone();
    tokio::spawn(async move {
        let mut last_ip = String::new();
        loop {
            match fetch_ipv4().await {
                Ok(ip) if ip != last_ip => {
                    *ipv4_state.ipv4_address.write().await = ip.clone();
                    ipv4_state.send_text(format!("ipv4,{}", ip));
                    info!("IPv4 address updated: {}", ip);
                    last_ip = ip;
                }
                Err(e) => debug!("Failed to fetch IPv4: {}", e),
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });

    serve_connections(listener, app, state, session_manager, enable_tls).await
}

pub(crate) async fn self_test_http(
    state: Arc<SharedState>,
) -> Result<(), Box<dyn std::error::Error>> {
    let tls = state.config.http.tls;
    if tls && !cfg!(feature = "tls") {
        return Err("TLS is enabled but this build lacks TLS support".into());
    }
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let scheme = if tls { "https" } else { "http" };
    let url = format!("{scheme}://{}/version", listener.local_addr()?);
    // Exercise the real route and middleware, without exposing management endpoints.
    let app = http_router(state.clone(), None, None).layer(middleware::from_fn(
        |req: Request<Body>, next: middleware::Next| async move {
            if req.uri().path() == "/version" {
                next.run(req).await
            } else {
                StatusCode::NOT_FOUND.into_response()
            }
        },
    ));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .danger_accept_invalid_certs(true) // Only this loopback request, including self-signed TLS.
        .build()?;
    tokio::select! {
        result = serve_connections(listener, app, state, None, tls) => result,
        response = client.get(url).send() => {
            let status = response?.status();
            if status != StatusCode::OK {
                return Err(format!("/version returned {status}").into());
            }
            Ok(())
        }
    }
}

fn http_router(
    state: Arc<SharedState>,
    session_manager: Option<&Arc<SessionManager>>,
    apps_state: Option<Arc<AppsState>>,
) -> Router {
    // Check for embedded assets first, then fall back to filesystem
    let use_embedded = has_embedded_assets() && std::env::var("IVNC_WEB_ROOT").is_err();

    if use_embedded {
        info!("Serving web UI from embedded assets");
    } else {
        let static_root = std::env::var("IVNC_WEB_ROOT").unwrap_or_else(|_| "web/ivnc".to_string());
        let cwd = std::env::current_dir().ok();
        let index_path = PathBuf::from(&static_root).join("index.html");
        info!("Serving web UI from {:?} (cwd: {:?})", static_root, cwd);
        if !index_path.exists() {
            info!("Web UI index not found at {:?}", index_path);
        }
    }

    // Build router
    let mut app = Router::new()
        .route("/", get(index_handler))
        .route("/index.html", get(index_handler))
        .route("/connect", get(index_handler))
        .route("/ai", get(ai_handler))
        .route("/ai.html", get(ai_handler))
        .route(
            "/auth/login",
            get(auth::login_page)
                .post(auth::login)
                // JSON can escape each password byte as six ASCII characters.
                .layer(DefaultBodyLimit::max(6 * 4096 + 1024)),
        )
        .route("/login.html", get(auth::login_page))
        .route("/auth/session", get(auth::status))
        .route(
            "/auth/auto-login",
            post(auth::auto_login).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/auth/logout", post(auth::logout))
        .route(
            "/api/settings/access",
            get(auth::access_get)
                .put(auth::access_put)
                .layer(DefaultBodyLimit::max(32768)),
        )
        .route(
            "/api/settings/access/current-ip",
            post(auth::access_add_current).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/health", get(health_handler))
        .route("/version", get(public_version_handler))
        .route("/metrics", get(metrics_handler))
        .route("/clients", get(clients_handler))
        .route("/api/render-status", get(render_status_handler))
        .route("/api/windows/{key}/preview", get(window_preview_handler))
        .route("/ui-config", get(ui_config_handler))
        .route("/ws-config", get(ws_config_handler))
        .route("/api/downloads", get(downloads::list))
        .route("/api/downloads/file", get(downloads::file))
        .route("/api/change-password", post(change_password_handler))
        .route("/api/version", get(get_version_handler))
        .route("/api/restart", post(restart_handler))
        .route("/api/shutdown", post(shutdown_handler))
        .route("/api/upgrade/ws", get(upgrade_ws_handler))
        .route("/api/connections", get(connections_handler))
        .route("/api/connections/{id}/disconnect", post(disconnect_handler))
        .route("/api/ipv4", get(ipv4_handler))
        .route("/api/proxy/status", get(proxy_status_handler))
        .route("/api/proxy/start", post(proxy_start_handler))
        .route("/api/proxy/restart", post(proxy_restart_handler))
        .route("/proxy", get(proxy_panel_root_handler))
        .route("/proxy/", any(proxy_panel_handler))
        .route("/proxy/{*path}", any(proxy_panel_handler))
        .route("/proxy-ws/{*path}", get(proxy_panel_ws_handler))
        .route("/terminal/ws", get(terminal_ws_handler))
        .route(
            "/api/agent/config",
            get(crate::agent::api::config_get).put(crate::agent::api::config_put),
        )
        .route(
            "/api/agent/test",
            post(crate::agent::api::test_post).layer(DefaultBodyLimit::max(32768)),
        )
        .route("/api/agent/ws", get(crate::agent::service::ws_handler))
        .route(
            "/api/agent/images",
            post(crate::agent::api::add_image).layer(DefaultBodyLimit::max(4 << 20)),
        )
        .route("/api/agent/picture", get(crate::agent::api::picture))
        .route(
            "/api/agent/picture/{task}/{number}",
            get(crate::agent::api::picture),
        )
        .route(
            "/api/agent/tasks",
            get(crate::agent::api::tasks).delete(crate::agent::api::tasks),
        )
        .route("/api/agent/im", get(crate::agent::api::im))
        .route(
            "/api/agent/im/telegram",
            post(crate::agent::api::im)
                .put(crate::agent::api::im)
                .delete(crate::agent::api::im),
        )
        .route("/api/agent/im/telegram/code", post(crate::agent::api::im))
        .route("/api/agent/im/telegram/test", post(crate::agent::api::im))
        .route(
            "/api/agent/im/wechat",
            post(crate::agent::api::im)
                .put(crate::agent::api::im)
                .delete(crate::agent::api::im),
        )
        .route("/api/agent/im/wechat/digits", post(crate::agent::api::im))
        .route("/api/agent/im/wechat/login", delete(crate::agent::api::im))
        .route("/api/agent/im/wechat/test", post(crate::agent::api::im))
        .route(
            "/api/agent/assistants",
            get(crate::agent::api::assistants).post(crate::agent::api::assistants),
        )
        .route(
            "/api/agent/assistants/{id}",
            axum::routing::put(crate::agent::api::assistants).delete(crate::agent::api::assistants),
        )
        .route(
            "/api/agent/assistants/{id}/key",
            post(crate::agent::api::assistants),
        )
        .route(
            "/api/agent/schedules",
            get(crate::agent::api::schedules).post(crate::agent::api::schedules),
        )
        .route(
            "/api/agent/schedules/{id}",
            axum::routing::put(crate::agent::api::schedules).delete(crate::agent::api::schedules),
        )
        .route(
            "/api/agent/schedules/{id}/run",
            post(crate::agent::api::schedules),
        )
        .route(
            "/api/agent/conversations",
            get(crate::agent::api::conversations),
        )
        .route(
            "/api/agent/conversations/{id}",
            get(crate::agent::api::conversations).delete(crate::agent::api::conversations),
        )
        .route(
            "/api/agent/tasks/{id}",
            get(crate::agent::api::tasks).delete(crate::agent::api::tasks),
        )
        .route(
            "/api/agent/tasks/{id}/schedules/{entry}/undo",
            post(crate::agent::api::undo_schedule),
        )
        .route(
            "/api/agent/tasks/{id}/memories/{entry}/undo",
            post(crate::agent::api::undo_memory),
        )
        .route(
            "/api/agent/tasks/{id}/memories/{offer}/save",
            post(crate::agent::api::save_memory),
        )
        .route("/internal/agent", get(crate::agent::worker::handler));

    app = app
        .route("/api/console/overview", get(console_overview_handler))
        .route(
            "/api/console/settings",
            get(console_settings_get_handler).put(console_settings_put_handler),
        )
        .route(
            "/api/console/display",
            get(console_display_get_handler).put(console_display_put_handler),
        )
        .route(
            "/api/console/clipboard-policy",
            put(worker_clipboard_policy_handler),
        )
        .route("/api/console/keyframe", post(console_keyframe_handler))
        .route("/api/capabilities", get(capabilities_handler))
        .route("/api/capabilities/apps", get(capability_apps_handler))
        .route("/api/capabilities/tools", get(capability_tools_handler))
        .route("/api/capabilities/calls", get(capability_calls_handler))
        .route(
            "/api/capabilities/tools/{tool_id}/call",
            post(capability_tool_call_handler),
        );

    // Add WebRTC signaling endpoint if session manager is provided
    if let Some(manager) = session_manager {
        info!("Adding WebRTC signaling endpoint at /webrtc");
        let state_clone = state.clone();
        let manager_clone = manager.clone();
        let signaling_handler = move |headers: axum::http::HeaderMap,
                                      Extension(auth): Extension<AuthContext>,
                                      ws: WebSocketUpgrade| {
            let state = state_clone.clone();
            let manager = manager_clone.clone();
            let host_str = headers
                .get(axum::http::header::HOST)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            async move {
                ws.on_upgrade(move |socket| async move {
                    crate::transport::handle_signaling_connection(
                        socket,
                        state,
                        manager,
                        host_str,
                        auth,
                        remote_view(&headers),
                    )
                    .await;
                })
            }
        };
        app = app
            .route("/webrtc", get(signaling_handler.clone()))
            .route("/webrtc/signaling", get(signaling_handler.clone()))
            .route("/webrtc/signaling/", get(signaling_handler.clone()))
            .route("/{app}/signaling", get(signaling_handler.clone()))
            .route("/{app}/signaling/", get(signaling_handler));
    }

    // Apps management routes
    if let Some(_apps) = &apps_state {
        app = app.route("/console", get(console_handler));
        info!("Apps console enabled at /console");
    }

    // Set up fallback for static files
    let auth_state = state.clone();
    let mut app: Router<()> = if use_embedded {
        app.fallback(embedded_fallback_handler).with_state(state)
    } else {
        let static_root = std::env::var("IVNC_WEB_ROOT").unwrap_or_else(|_| "web/ivnc".to_string());
        app.fallback_service(static_files(&static_root))
            .with_state(state)
    };

    if auth_state.config.agent.enabled && !crate::remote::worker::is_worker() {
        app = app.merge(crate::agent::service::mcp::router(auth_state.clone()));
    }

    // Merge apps routes after with_state (both are Router<()> now)
    if let Some(ref apps) = apps_state {
        app = app.merge(crate::apps::api::router(apps.clone()));
        app = app.merge(crate::remote::gateway::router(
            apps.clone(),
            auth_state.clone(),
        ));
    }

    app.layer(middleware::from_fn_with_state(
        auth_state.clone(),
        proxy_panel_absolute_path_middleware,
    ))
    .layer(middleware::from_fn_with_state(
        auth_state.clone(),
        auth::middleware,
    ))
    .layer(middleware::from_fn_with_state(
        auth_state,
        console_remote_access_middleware,
    ))
    .layer(middleware::from_fn(worker_boundary))
}

async fn serve_connections(
    listener: TcpListener,
    app: Router,
    metrics_state: Arc<SharedState>,
    session_manager: Option<Arc<SessionManager>>,
    enable_tls: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let local_addr = listener.local_addr()?;

    // TLS setup
    #[cfg(feature = "tls")]
    let tls_acceptor = if enable_tls {
        let acceptor = create_tls_acceptor()?;
        info!("HTTPS+ICE-TCP server listening on https://{}", local_addr);
        Some(acceptor)
    } else {
        info!("HTTP+ICE-TCP server listening on http://{}", local_addr);
        None
    };
    #[cfg(not(feature = "tls"))]
    {
        let _ = enable_tls;
        info!("HTTP+ICE-TCP server listening on http://{}", local_addr);
    }

    if session_manager.is_some() {
        info!(
            "Same-port ICE-TCP multiplexing enabled on :{}",
            local_addr.port()
        );
    }

    // Accept loop with first-byte protocol splitting
    loop {
        #[allow(unused_mut)] // TLS redirects write to the socket before the HTTP service owns it.
        let (mut tcp_stream, peer_addr) = match listener.accept().await {
            Ok(conn) => conn,
            Err(e) => {
                warn!("TCP accept error: {}", e);
                continue;
            }
        };

        if let Err(e) = tcp_stream.set_nodelay(true) {
            warn!("Cannot set TCP_NODELAY for {peer_addr}: {e}");
        }
        let app = app.clone();
        let sm = session_manager.clone();
        let media_router = metrics_state.media_router.clone();
        let conn_state = metrics_state.clone();
        #[cfg(feature = "tls")]
        let tls_acceptor = tls_acceptor.clone();

        tokio::spawn(async move {
            let mut first_bytes = vec![0u8; 8];
            let peek_result = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                tcp_stream.peek(&mut first_bytes),
            )
            .await;
            let n = match peek_result {
                Ok(Ok(0)) | Err(_) => return,
                Ok(Ok(n)) => n,
                Ok(Err(e)) => {
                    debug!("Peek error from {}: {}", peer_addr, e);
                    return;
                }
            };
            first_bytes.truncate(n);
            // If we only got the first byte and it's a TLS/DTLS handshake marker,
            // try a quick re-peek to disambiguate version (0x03 vs 0xFE).
            if first_bytes.len() < 2 && first_bytes.first() == Some(&0x16) {
                let mut retry_buf = vec![0u8; 8];
                if let Ok(Ok(n2)) = tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    tcp_stream.peek(&mut retry_buf),
                )
                .await
                {
                    if n2 > 0 {
                        retry_buf.truncate(n2);
                        first_bytes = retry_buf;
                    }
                }
            }
            let kind = classify_first_bytes(&first_bytes);
            debug!(
                "Connection from {} classified as {:?} (first_bytes={:02x?})",
                peer_addr, kind, &first_bytes
            );

            // Record protocol classification metric
            conn_state.record_protocol_classification(match kind {
                ConnectionType::Http => "http",
                ConnectionType::IceTcp => "ice_tcp",
                ConnectionType::Tls => "tls",
                ConnectionType::Unknown => "unknown",
            });

            // In TLS mode: disambiguate TLS vs DTLS by version bytes
            #[cfg(feature = "tls")]
            if let Some(ref acceptor) = tls_acceptor {
                if kind == ConnectionType::Tls {
                    // TLS handshake
                    match acceptor.accept(tcp_stream).await {
                        Ok(tls_stream) => {
                            let socket =
                                downloads::Connection::new(tls_stream.get_ref().0, peer_addr);
                            serve_http(TokioIo::new(tls_stream), app, peer_addr, true, socket.ok())
                                .await;
                        }
                        Err(e) => {
                            debug!("TLS handshake error from {}: {}", peer_addr, e);
                        }
                    }
                    return;
                }
                // Non-TLS: route HTTP if detected, otherwise ICE-TCP
                match kind {
                    ConnectionType::Http => {
                        debug!("Rejecting plaintext HTTP on TLS port from {}", peer_addr);
                        let body = "HTTPS required";
                        let response = format!(
                            "HTTP/1.1 426 Upgrade Required\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: text/plain\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = tcp_stream.write_all(response.as_bytes()).await;
                        let _ = tcp_stream.shutdown().await;
                    }
                    ConnectionType::IceTcp | ConnectionType::Unknown | ConnectionType::Tls => {
                        handle_ice_connection(tcp_stream, peer_addr, sm, media_router).await;
                    }
                }
                return;
            }

            // Non-TLS mode: first-byte classification
            match kind {
                ConnectionType::IceTcp => {
                    handle_ice_connection(tcp_stream, peer_addr, sm, media_router).await
                }
                ConnectionType::Http | ConnectionType::Tls => {
                    let socket = downloads::Connection::new(&tcp_stream, peer_addr);
                    serve_http(TokioIo::new(tcp_stream), app, peer_addr, false, socket.ok()).await;
                }
                ConnectionType::Unknown => {
                    warn!(
                        "Unrecognized protocol from {} (first_bytes={:02x?}), closing",
                        peer_addr, &first_bytes
                    );
                }
            }
        });
    }
}

/// Serve HTTP over a generic IO stream
async fn serve_http<I>(
    io: TokioIo<I>,
    app: Router<()>,
    peer_addr: SocketAddr,
    secure: bool,
    socket: Option<downloads::Connection>,
) where
    I: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let service = hyper::service::service_fn(move |req| {
        let mut app = app.clone();
        let socket = socket.clone();
        async move {
            let mut req = req;
            if let Some(socket) = socket {
                req.extensions_mut().insert(socket);
            }
            req.extensions_mut().insert(HttpPeerAddr(peer_addr));
            req.extensions_mut().insert(TransportSecurity(secure));
            app.call(req).await
        }
    });
    let _ = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new())
        .serve_connection_with_upgrades(io, service)
        .await;
}

/// Handle an ICE-TCP connection
async fn handle_ice_connection(
    mut stream: tokio::net::TcpStream,
    peer_addr: std::net::SocketAddr,
    sm: Option<Arc<SessionManager>>,
    media: Arc<crate::remote::media::MediaRouter>,
) {
    let first = match crate::remote::media::first_frame(&mut stream).await {
        Ok(v) => v,
        Err(_) => return,
    };
    let (stream, first) = match media.try_relay(stream, first).await {
        Ok(Some(v)) => v,
        _ => return,
    };
    if let Some(sm) = sm {
        if let Err(e) = sm
            .handle_ice_tcp_connection(stream, peer_addr, sm.listen_addr(), &first)
            .await
        {
            debug!("ICE session rejected: {}", e);
        }
    }
}

fn worker_path_allowed(path: &str) -> bool {
    matches!(
        path,
        "/health"
            | "/webrtc"
            | "/ui-config"
            | "/ws-config"
            | "/api/render-status"
            | "/api/downloads"
            | "/api/downloads/file"
            | "/api/console/display"
            | "/api/console/clipboard-policy"
            | "/internal/agent"
    )
}

fn state_change_needs_same_origin(path: &str) -> bool {
    path.starts_with("/api/apps")
        || path == "/api/market"
        || path.starts_with("/api/market/")
        || path.starts_with("/api/remote/")
        || path.starts_with("/app-view/")
        || path == "/api/agent"
        || path.starts_with("/api/agent/")
}

async fn worker_boundary(req: Request<Body>, next: middleware::Next) -> Response {
    let path = req.uri().path();
    if crate::remote::worker::is_worker() && !worker_path_allowed(path) {
        return auth::no_store((StatusCode::NOT_FOUND, "Not found").into_response());
    }
    if state_change_needs_same_origin(path)
        && !matches!(*req.method(), Method::GET | Method::HEAD)
        && !crate::remote::gateway::same_origin(req.headers())
    {
        return (StatusCode::FORBIDDEN, "Invalid request origin").into_response();
    }
    // This outer boundary also covers public routes and disabled features
    // which can return a 404 before the authentication middleware runs.
    let response = next.run(req).await;
    if response.status() == StatusCode::NOT_FOUND {
        return auth::no_store(response);
    }
    response
}

/// Serves the configured certificate and reloads it when the files change, so a
/// renewed certificate takes effect without restarting running applications.
#[cfg(feature = "tls")]
#[derive(Debug)]
struct ReloadingCertificate {
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
    state: std::sync::Mutex<(
        Arc<rustls::sign::CertifiedKey>,
        Option<std::time::SystemTime>,
        std::time::Instant,
    )>,
}

#[cfg(feature = "tls")]
impl ReloadingCertificate {
    fn new(cert: std::path::PathBuf, key: std::path::PathBuf) -> Result<Self, String> {
        let loaded = Self::load(&cert, &key)?;
        let modified = Self::modified(&cert, &key);
        Ok(Self {
            cert,
            key,
            state: std::sync::Mutex::new((loaded, modified, std::time::Instant::now())),
        })
    }

    fn load(cert: &StdPath, key: &StdPath) -> Result<Arc<rustls::sign::CertifiedKey>, String> {
        use rustls::pki_types::pem::PemObject;
        let chain = rustls::pki_types::CertificateDer::pem_file_iter(cert)
            .map_err(|e| format!("Cannot read certificate {}: {e}", cert.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Invalid certificate {}: {e}", cert.display()))?;
        if chain.is_empty() {
            return Err(format!("No certificate in {}", cert.display()));
        }
        let key = rustls::pki_types::PrivateKeyDer::from_pem_file(key)
            .map_err(|e| format!("Cannot read private key {}: {e}", key.display()))?;
        let signing = rustls::crypto::ring::sign::any_supported_type(&key)
            .map_err(|e| format!("Unsupported private key: {e}"))?;
        let certified = rustls::sign::CertifiedKey::new(chain, signing);
        certified
            .keys_match()
            .map_err(|e| format!("Certificate and private key do not match: {e}"))?;
        Ok(Arc::new(certified))
    }

    fn modified(cert: &StdPath, key: &StdPath) -> Option<std::time::SystemTime> {
        let time = |p: &StdPath| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        time(cert).max(time(key))
    }
}

#[cfg(feature = "tls")]
impl rustls::server::ResolvesServerCert for ReloadingCertificate {
    fn resolve(
        &self,
        _hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let mut state = self.state.lock().unwrap();
        if state.2.elapsed() >= Duration::from_secs(60) {
            state.2 = std::time::Instant::now();
            let modified = Self::modified(&self.cert, &self.key);
            if modified != state.1 {
                match Self::load(&self.cert, &self.key) {
                    Ok(loaded) => {
                        info!("Reloaded TLS certificate {}", self.cert.display());
                        *state = (loaded, modified, state.2);
                    }
                    // A half-written renewal keeps the previous certificate in service.
                    Err(e) => warn!("Keeping the current TLS certificate: {}", e),
                }
            }
        }
        Some(state.0.clone())
    }
}

#[cfg(feature = "tls")]
fn create_tls_acceptor() -> Result<tokio_rustls::TlsAcceptor, Box<dyn std::error::Error>> {
    use rustls::ServerConfig;
    use std::sync::Arc as StdArc;

    let root = crate::paths::ivnc_home().join("tls");
    std::fs::create_dir_all(&root)?;
    let custom_cert = std::env::var_os("IVNC_TLS_CERT_FILE").map(std::path::PathBuf::from);
    let custom_key = std::env::var_os("IVNC_TLS_KEY_FILE").map(std::path::PathBuf::from);
    let (cert_path, key_path) = match (custom_cert, custom_key) {
        (Some(cert), Some(key)) => (cert, key),
        (None, None) => (root.join("cert.pem"), root.join("key.pem")),
        _ => return Err("Set both IVNC_TLS_CERT_FILE and IVNC_TLS_KEY_FILE, or neither".into()),
    };
    let custom = std::env::var_os("IVNC_TLS_CERT_FILE").is_some();
    if !custom && (cert_path.exists() != key_path.exists()) {
        return Err(format!(
            "Incomplete TLS identity in {}; remove the remaining file to generate a new one",
            root.display()
        )
        .into());
    }
    if !custom && !cert_path.exists() {
        let mut names = vec![
            "localhost".to_string(),
            "ivnc.local".to_string(),
            "127.0.0.1".to_string(),
            "::1".to_string(),
        ];
        if let Ok(extra) = std::env::var("IVNC_TLS_NAMES") {
            names.extend(
                extra
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
        }
        let cert = rcgen::generate_simple_self_signed(names)?;
        crate::remote::store::private_write(&key_path, cert.key_pair.serialize_pem().as_bytes())?;
        crate::remote::store::private_write(&cert_path, cert.cert.pem().as_bytes())?;
    }
    let resolver = ReloadingCertificate::new(cert_path, key_path)?;

    let config =
        ServerConfig::builder_with_provider(StdArc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_cert_resolver(StdArc::new(resolver));

    info!("TLS enabled with configured certificate");
    Ok(tokio_rustls::TlsAcceptor::from(StdArc::new(config)))
}

/// A probe must work even after login expires. Close immediately without
/// entering signaling, creating a media session or logging each attempt.
async fn health_handler(
    State(state): State<Arc<SharedState>>,
    Extension(TransportSecurity(secure)): Extension<TransportSecurity>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    if let Ok(ws) = upgrade {
        if !auth::same_origin(&headers, secure, true) {
            return StatusCode::FORBIDDEN.into_response();
        }
        return ws.on_upgrade(|mut socket| async move {
            let _ = socket.send(AxumWsMessage::Close(None)).await;
        });
    }
    let uptime = state.uptime();
    let clients = state.connection_count();

    format!(
        r#"{{
  "status": "healthy",
  "uptime_seconds": {:.2},
  "connections": {},
  "version": "{}"
}}"#,
        uptime.as_secs_f64(),
        clients,
        env!("CARGO_PKG_VERSION")
    )
    .into_response()
}

/// Metrics handler (Prometheus format)
async fn metrics_handler(State(state): State<Arc<SharedState>>) -> String {
    let uptime = state.uptime().as_secs_f64();
    let clients = state.connection_count();
    let stats = state.stats.lock().unwrap().clone();

    format!(
        r#"# HELP ivnc_uptime_seconds Server uptime in seconds
# TYPE ivnc_uptime_seconds counter
ivnc_uptime_seconds {}
# HELP ivnc_connections Current number of connections
# TYPE ivnc_connections gauge
ivnc_connections {}
# HELP ivnc_cpu_percent Process CPU usage percent
# TYPE ivnc_cpu_percent gauge
ivnc_cpu_percent {}
# HELP ivnc_mem_bytes Process RSS in bytes
# TYPE ivnc_mem_bytes gauge
ivnc_mem_bytes {}
# HELP ivnc_client_latency_ms Client-reported latency in ms
# TYPE ivnc_client_latency_ms gauge
ivnc_client_latency_ms {}
# HELP ivnc_client_fps Client-reported FPS
# TYPE ivnc_client_fps gauge
ivnc_client_fps {}
# HELP ivnc_proto_connections_total Protocol classification counters
# TYPE ivnc_proto_connections_total counter
ivnc_proto_connections_total{{protocol="http"}} {}
ivnc_proto_connections_total{{protocol="ice_tcp"}} {}
ivnc_proto_connections_total{{protocol="tls"}} {}
ivnc_proto_connections_total{{protocol="unknown"}} {}
"#,
        uptime,
        clients,
        stats.cpu_percent,
        stats.mem_used,
        stats.client_latency_ms,
        stats.client_fps,
        stats.proto_http,
        stats.proto_ice_tcp,
        stats.proto_tls,
        stats.proto_unknown
    )
}

#[derive(Deserialize)]
struct WindowPreviewQuery {
    w: Option<u32>,
    h: Option<u32>,
    since: Option<u64>,
}

async fn window_preview_handler(
    State(state): State<Arc<SharedState>>,
    Path(key): Path<String>,
    Query(query): Query<WindowPreviewQuery>,
) -> Response {
    use crate::web::window_preview::{
        bounds, encode_jpeg, WindowPreviewReply, WindowPreviewRequest,
    };
    let no_store = |status: StatusCode| {
        Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, "no-store")
    };
    let Ok(key) = uuid::Uuid::parse_str(&key) else {
        return no_store(StatusCode::BAD_REQUEST)
            .body(Body::empty())
            .unwrap();
    };
    let (width, height) = bounds(query.w, query.h);
    let (reply, receiver) = tokio::sync::oneshot::channel();
    let request = WindowPreviewRequest {
        key,
        width,
        height,
        since: query.since,
        reply,
    };
    if state.window_previews.push(request).is_err() {
        return no_store(StatusCode::SERVICE_UNAVAILABLE)
            .header(header::RETRY_AFTER, "1")
            .body(Body::empty())
            .unwrap();
    }
    let reply = match tokio::time::timeout(Duration::from_secs(3), receiver).await {
        Ok(Ok(reply)) => reply,
        _ => {
            return no_store(StatusCode::SERVICE_UNAVAILABLE)
                .body(Body::empty())
                .unwrap()
        }
    };
    let tagged = |builder: axum::http::response::Builder, seq: u64, minimized: bool| {
        builder
            .header("X-Ivnc-Preview-Seq", seq.to_string())
            .header("X-Ivnc-Window-Minimized", if minimized { "1" } else { "0" })
    };
    match reply {
        WindowPreviewReply::Frame {
            width,
            height,
            pixels,
            seq,
            minimized,
        } => match tokio::task::spawn_blocking(move || encode_jpeg(width, height, &pixels)).await {
            Ok(Ok(jpeg)) => tagged(no_store(StatusCode::OK), seq, minimized)
                .header(header::CONTENT_TYPE, "image/jpeg")
                .body(Body::from(jpeg))
                .unwrap(),
            _ => no_store(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Body::empty())
                .unwrap(),
        },
        WindowPreviewReply::Unchanged { seq, minimized } => {
            tagged(no_store(StatusCode::NO_CONTENT), seq, minimized)
                .body(Body::empty())
                .unwrap()
        }
        WindowPreviewReply::NotFound => {
            no_store(StatusCode::NOT_FOUND).body(Body::empty()).unwrap()
        }
        WindowPreviewReply::Superseded => {
            no_store(StatusCode::CONFLICT).body(Body::empty()).unwrap()
        }
        WindowPreviewReply::Failed => no_store(StatusCode::SERVICE_UNAVAILABLE)
            .body(Body::empty())
            .unwrap(),
    }
}

async fn render_status_handler(
    State(state): State<Arc<SharedState>>,
) -> axum::Json<serde_json::Value> {
    let stats = state.stats.lock().unwrap().clone();
    let client_viewers = state.client_viewer_summary();
    axum::Json(serde_json::json!({
        "render_state": state.render_state().as_str(),
        "ivnc_cpu_percent": stats.cpu_percent,
        "mem_used": stats.mem_used,
        "viewer_count": state.webrtc_sessions(),
        "rtp_receiver_count": state.rtp_receiver_count(),
        "connections": state.connection_count(),
        "has_active_viewer": client_viewers.has_active_viewer,
        "all_clients_inactive": client_viewers.all_clients_inactive,
        "has_recent_client_wakeup": client_viewers.has_recent_client_wakeup,
        "uptime_seconds": state.uptime().as_secs_f64()
    }))
}

async fn console_remote_access_middleware(
    State(state): State<Arc<SharedState>>,
    req: Request<Body>,
    next: middleware::Next,
) -> Response {
    if !state.config.agent.enabled
        && (matches!(req.uri().path(), "/ai" | "/ai.html" | "/ai.js")
            || hashed_asset(req.uri().path()) == Some("ai"))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    if state.config.ui_features.console_enabled || !is_console_management_path(req.uri().path()) {
        return next.run(req).await;
    }

    let peer_is_loopback = req
        .extensions()
        .get::<HttpPeerAddr>()
        .map(|addr| addr.0.ip().is_loopback())
        .unwrap_or(false);
    let host_is_loopback = req
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(host_header_is_loopback)
        .unwrap_or(false);

    if peer_is_loopback && host_is_loopback {
        return next.run(req).await;
    }

    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("Not Found"))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn is_console_management_path(path: &str) -> bool {
    path == "/console"
        || path == "/console/"
        || path == "/console.html"
        || path == "/console.css"
        || path == "/console.js"
        || hashed_asset(path) == Some("console")
        || path.starts_with("/api/console/")
        || path == "/api/apps"
        || path.starts_with("/api/apps/")
        || path == "/api/market"
        || path.starts_with("/api/market/")
        || path.starts_with("/api/remote/")
        || path == "/api/capabilities"
        || path.starts_with("/api/capabilities/")
        || path == "/api/agent/config"
        || path == "/api/agent/test"
}

fn host_header_is_loopback(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host == "localhost" || host == "127.0.0.1" || host == "[::1]" || host == "::1" {
        return true;
    }
    if let Some((name, _port)) = host.rsplit_once(':') {
        return name == "localhost" || name == "127.0.0.1" || name == "[::1]";
    }
    false
}

/// The desktop's session count poll also checks authenticated reachability.
async fn clients_handler(State(state): State<Arc<SharedState>>) -> axum::Json<serde_json::Value> {
    axum::Json(json!({
        "webrtc_sessions": state.webrtc_sessions(),
        "ui_version": ui_version(),
    }))
}

/// UI configuration handler
async fn ui_config_handler(State(state): State<Arc<SharedState>>) -> String {
    state.ui_config_json()
}

// The authenticated gateway builds worker requests from scratch. A client
// cannot override the source instance's remote classification.
fn remote_view(headers: &axum::http::HeaderMap) -> bool {
    crate::remote::worker::is_worker() && headers.get("x-ivnc-remote").is_some_and(|v| v == "1")
}

/// WebSocket configuration handler
async fn ws_config_handler(
    State(state): State<Arc<SharedState>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let policy = state.config.uplink.clone();
    let remote = remote_view(&headers);
    // Capability probes may spawn pactl. Keep a burst of requests from
    // exhausting blocking threads or holding up ordinary playback.
    static PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let uplink = if let Ok(permit) = PROBES.try_acquire() {
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::uplink::capabilities(&policy, remote)
        })
        .await
        .unwrap_or_default()
    } else {
        serde_json::Value::Null
    };
    let payload = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ui_version": ui_version(),
        "ws_port": state.config.http.port,
        "tcp_only": state.config.webrtc.tcp_only,
        "web_navigation": crate::remote::worker::launch()
            .filter(|l| l.app.webkit_url().is_some()).map(|_| 1),
        "upload_ack": 1,
        "download": downloads::enabled(&state).then_some(1),
        "uplink": uplink
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap()
}

/// Connections handler - returns all active connections
async fn connections_handler(State(state): State<Arc<SharedState>>) -> Response {
    let json = state.get_connections_json();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json))
        .unwrap()
}

/// Disconnect handler - disconnects a specific connection
async fn disconnect_handler(
    State(state): State<Arc<SharedState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    // Send force disconnect notification to client before closing
    state.send_text(format!("force_disconnect,{}", id));

    // Wait briefly for message to be sent
    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

    state.disconnect_connection(&id);

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"success":true}"#))
        .unwrap()
}

/// IPv4 handler - returns current IPv4 address
async fn ipv4_handler(State(state): State<Arc<SharedState>>) -> Response {
    let ip = state.ipv4_address.read().await.clone();
    let json = json!({"ipv4": if ip.is_empty() { None } else { Some(ip) }}).to_string();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json))
        .unwrap()
}

/// Browser terminal WebSocket endpoint.
async fn terminal_ws_handler(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    ws: WebSocketUpgrade,
) -> Response {
    if !state.config.terminal.enabled {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"error":"terminal disabled"}"#))
            .unwrap();
    }

    ws.max_message_size(16 * 1024 * 1024)
        .on_upgrade(move |socket| async move {
            auth.run(crate::terminal::ws::handle_terminal_websocket(
                socket, state,
            ))
            .await;
        })
        .into_response()
}

/// Fetch IPv4 address from ipv4.im
async fn fetch_ipv4() -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("curl/7.68.0")
        .build()?;
    let response = client.get("https://ipv4.im").send().await?;
    parse_ipv4_response(response.status(), &response.text().await?)
}

fn parse_ipv4_response(
    status: StatusCode,
    body: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    if !status.is_success() {
        return Err(format!("ipv4.im returned {status}").into());
    }
    Ok(body.trim().parse::<std::net::Ipv4Addr>()?.to_string())
}

async fn index_handler(headers: HeaderMap) -> Response {
    // Check for embedded assets first, then fall back to filesystem
    let use_embedded = has_embedded_assets() && std::env::var("IVNC_WEB_ROOT").is_err();

    if use_embedded {
        return get_embedded_file("index.html", &headers).await;
    }

    // Fallback to filesystem
    let static_root = std::env::var("IVNC_WEB_ROOT").unwrap_or_else(|_| "web/ivnc".to_string());
    let index_path = PathBuf::from(&static_root).join("index.html");
    match tokio::fs::read(&index_path).await {
        Ok(data) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store, max-age=0")
            .body(Body::from(data))
            .unwrap(),
        Err(_) => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("index.html not found"))
            .unwrap(),
    }
}

/// Handler for serving embedded static files
async fn embedded_fallback_handler(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    get_embedded_file(uri.path(), &headers).await
}

// IVNC_WEB_ROOT keeps its navigation fallback, but an old chunk URL
// must never get a cacheable copy of the new index.html.
fn static_files(root: &str) -> Router {
    use super::embedded_assets::{StaticAsset, IMMUTABLE};
    let fallback = get(|uri: Uri, headers: HeaderMap| async move {
        if hashed_asset(uri.path()).is_some() {
            return StatusCode::NOT_FOUND.into_response();
        }
        index_handler(headers).await
    });
    Router::new()
        .fallback_service(ServeDir::new(root).fallback(fallback))
        .layer(middleware::map_response(
            |uri: Uri, mut response: Response| async move {
                if hashed_asset(uri.path()).is_none()
                    || !(response.status().is_success()
                        || response.status() == StatusCode::NOT_MODIFIED)
                {
                    return auth::no_store(response);
                }
                response.extensions_mut().insert(StaticAsset);
                response.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static(IMMUTABLE),
                );
                response
            },
        ))
}

/// Change password handler
async fn change_password_handler(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    axum::extract::Json(body): axum::extract::Json<serde_json::Value>,
) -> Response {
    if !state.config.http.basic_auth_enabled {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(password) = body.get("new_password").and_then(|v| v.as_str()) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error":"missing new_password field"}),
        );
    };
    if !(4..=4096).contains(&password.len()) {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error":"password must be 4–4096 bytes"}),
        );
    }
    if password == crate::config::DEFAULT_BASIC_AUTH_PASSWORD {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error":"default_password_forbidden"}),
        );
    }
    match auth.change_password(password.to_owned()).await {
        Ok(true) => {
            info!("Password changed via /api/change-password");
            json_response(StatusCode::OK, json!({"ok":true}))
        }
        Ok(false) => json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error":"authentication_required"}),
        ),
        Err(error) => {
            warn!("Cannot save web login password: {error}");
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"password_save_failed"}),
            )
        }
    }
}

/// Console page handler - serves the Apps management UI
async fn console_handler(headers: HeaderMap) -> Response {
    serve_page("console.html", &headers).await
}

async fn ai_handler(headers: HeaderMap) -> Response {
    serve_page("ai.html", &headers).await
}

async fn serve_page(file: &'static str, headers: &HeaderMap) -> Response {
    // Check for embedded assets first, then fall back to filesystem
    let use_embedded = has_embedded_assets() && std::env::var("IVNC_WEB_ROOT").is_err();

    if use_embedded {
        return get_embedded_file(file, headers).await;
    }

    // Fallback to filesystem
    let static_root = std::env::var("IVNC_WEB_ROOT").unwrap_or_else(|_| "web/ivnc".to_string());
    let path = PathBuf::from(&static_root).join(file);
    match tokio::fs::read(&path).await {
        Ok(data) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store, max-age=0")
            .body(Body::from(data))
            .unwrap(),
        Err(_) => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from(format!("{file} not found")))
            .unwrap(),
    }
}

async fn console_overview_handler(State(state): State<Arc<SharedState>>) -> Response {
    let display = state.display.snapshot();
    let (screen_width, screen_height) = (display.desktop.width, display.desktop.height);
    let stats = state.stats.lock().unwrap().clone();
    json_response(
        StatusCode::OK,
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "build": {
                "commit": option_env!("IVNC_BUILD_GIT_COMMIT").unwrap_or("unknown"),
                "message": option_env!("IVNC_BUILD_GIT_MESSAGE").unwrap_or("unknown"),
            },
            "endpoints": {
                "console": "/console",
                "desktop": "/",
            },
            "display": {
                "width": screen_width,
                "height": screen_height,
                "configured_width": state.config.display.width,
                "configured_height": state.config.display.height,
                "configured_scale": state.config.display.scale,
                "refresh_rate": state.config.display.refresh_rate,
                "state": display,
            },
            "runtime": {
                "fps": stats.fps,
                "bandwidth_bps": stats.bandwidth,
                "cpu_percent": stats.cpu_percent,
                "mem_bytes": stats.mem_used,
                "target_fps": state.runtime_settings.target_fps(),
                "video_bitrate_kbps": state.runtime_settings.video_bitrate_kbps(),
                "audio_bitrate": state.runtime_settings.audio_bitrate(),
                "keyframe_interval": state.runtime_settings.keyframe_interval(),
            },
            "connections": {
                "webrtc_sessions": state.webrtc_sessions(),
            },
            "config_path": crate::console_config::config_path().to_string_lossy(),
        }),
    )
}

async fn console_settings_get_handler(State(state): State<Arc<SharedState>>) -> Response {
    let saved = crate::console_config::load().runtime;
    json_response(
        StatusCode::OK,
        json!({
            "saved": saved,
            "current": {
                "target_fps": state.runtime_settings.target_fps(),
                "video_bitrate_kbps": state.runtime_settings.video_bitrate_kbps(),
                "audio_bitrate": state.runtime_settings.audio_bitrate(),
                "keyframe_interval": state.runtime_settings.keyframe_interval(),
                "binary_clipboard_enabled": state.runtime_settings.binary_clipboard_enabled(),
            },
            "restart_required_fields": [
                "http.host",
                "http.port",
                "tls",
                "web_root",
                "features"
            ]
        }),
    )
}

async fn console_settings_put_handler(
    State(state): State<Arc<SharedState>>,
    axum::extract::Json(body): axum::extract::Json<crate::console_config::RuntimeConsoleConfig>,
) -> Response {
    let _update = state.runtime_settings.console_update_lock().await;
    match crate::console_config::update(|config| {
        let saved = &mut config.runtime;
        if body.target_fps.is_some() {
            saved.target_fps = body.target_fps;
        }
        if body.video_bitrate_kbps.is_some() {
            saved.video_bitrate_kbps = body.video_bitrate_kbps;
        }
        if body.audio_bitrate.is_some() {
            saved.audio_bitrate = body.audio_bitrate;
        }
        if body.keyframe_interval.is_some() {
            saved.keyframe_interval = body.keyframe_interval;
        }
        if body.binary_clipboard_enabled.is_some() {
            saved.binary_clipboard_enabled = body.binary_clipboard_enabled;
        }
    }) {
        Ok(()) => {
            if let Some(fps) = body.target_fps {
                state.runtime_settings.set_target_fps(fps);
            }
            if let Some(bitrate) = body.video_bitrate_kbps {
                state.runtime_settings.set_video_bitrate_kbps(bitrate);
            }
            if let Some(bitrate) = body.audio_bitrate {
                state.runtime_settings.set_audio_bitrate(bitrate);
            }
            if let Some(interval) = body.keyframe_interval {
                state.runtime_settings.set_keyframe_interval(interval);
            }
            if let Some(enabled) = body.binary_clipboard_enabled {
                state.runtime_settings.set_binary_clipboard_enabled(enabled);
            }

            let pending = if body.binary_clipboard_enabled.is_some() {
                if let Some(apps) = state.apps_state() {
                    let pending = apps.sync_worker_clipboards().await;
                    apps.refresh_window_apps();
                    pending
                } else {
                    0
                }
            } else {
                0
            };
            json_response(
                StatusCode::OK,
                json!({"ok": true, "applied": "runtime", "pending_workers":pending}),
            )
        }
        Err(err) => json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": err})),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClipboardPolicy {
    enabled: bool,
}

/// Only the manager's authenticated loopback request can reach this path; it
/// is absent from both app-view and source sharing proxy allowlists.
async fn worker_clipboard_policy_handler(
    State(state): State<Arc<SharedState>>,
    axum::extract::Json(body): axum::extract::Json<ClipboardPolicy>,
) -> Response {
    if !crate::remote::worker::is_worker() {
        return json_response(StatusCode::NOT_FOUND, json!({"error":"Not found"}));
    }
    state
        .runtime_settings
        .set_binary_clipboard_enabled(body.enabled);
    json_response(StatusCode::OK, json!({"ok":true,"enabled":body.enabled}))
}

#[derive(Default, Deserialize)]
struct DisplayScope {
    app_id: Option<String>,
}

/// Management is deliberately outside app-view/remote proxy allowlists.
/// A local worker is addressed only through its authenticated owner's console.
async fn worker_display_request(
    state: &SharedState,
    id: &str,
    body: Option<&crate::display::Resize>,
) -> Response {
    let Some(apps) = state.apps_state() else {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error":"No applications manager"}),
        );
    };
    let app = match apps.store.get(id) {
        Ok(app) if app.app_type == crate::apps::app::AppType::DesktopApp => app,
        _ => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error":"Choose a local desktop application; remote sizes are managed on the source instance"}),
            )
        }
    };
    match crate::apps::native::runs_in_worker(&app, &apps.remote) {
        Ok(true) => {}
        Ok(false) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error":"This application uses the main desktop"}),
            )
        }
        Err(e) => return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":e})),
    }
    let Some(endpoint) = apps.process.worker_endpoint(&app.id) else {
        return json_response(
            StatusCode::CONFLICT,
            json!({"error":"Application runtime is not running or not ready"}),
        );
    };
    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":e.to_string()}),
            )
        }
    };
    let url = format!("http://127.0.0.1:{}/api/console/display", endpoint.port);
    let request = if let Some(body) = body {
        client.put(url).json(body)
    } else {
        client.get(url)
    };
    match request
        .basic_auth("worker", Some(&endpoint.password))
        .send()
        .await
    {
        Ok(r) => {
            let status = r.status();
            match r.json::<serde_json::Value>().await {
                Ok(value) => json_response(status, value),
                Err(_) => json_response(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"Invalid worker display response"}),
                ),
            }
        }
        Err(_) => json_response(
            StatusCode::BAD_GATEWAY,
            json!({"error":"Application runtime is unavailable"}),
        ),
    }
}

async fn console_display_get_handler(
    State(state): State<Arc<SharedState>>,
    Query(scope): Query<DisplayScope>,
) -> Response {
    if let Some(id) = scope.app_id {
        return worker_display_request(&state, &id, None).await;
    }
    json_response(StatusCode::OK, json!(state.display.snapshot()))
}

async fn console_display_put_handler(
    State(state): State<Arc<SharedState>>,
    Query(scope): Query<DisplayScope>,
    axum::extract::Json(body): axum::extract::Json<crate::display::Resize>,
) -> Response {
    if let Some(id) = scope.app_id {
        return worker_display_request(&state, &id, Some(&body)).await;
    }
    match state.display.request(body) {
        Err((status, error)) => json_response(
            StatusCode::from_u16(status).unwrap(),
            json!({"error":error,"state":state.display.snapshot()}),
        ),
        Ok(completed) => match completed.await {
            Ok(Ok(snapshot)) => json_response(StatusCode::OK, json!(snapshot)),
            Ok(Err(error)) => json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error,"state":state.display.snapshot()}),
            ),
            Err(_) => json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"Display service stopped"}),
            ),
        },
    }
}

async fn console_keyframe_handler(State(state): State<Arc<SharedState>>) -> Response {
    state.runtime_settings.request_keyframe();
    json_response(StatusCode::OK, json!({"ok": true}))
}

async fn capabilities_handler(State(state): State<Arc<SharedState>>) -> Response {
    let Some(apps) = state.apps_state().cloned() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "apps manager is not initialized"}),
        );
    };
    let snapshot = crate::capabilities::build_snapshot(&apps).await;
    json_response(StatusCode::OK, json!(snapshot))
}

async fn capability_apps_handler(State(state): State<Arc<SharedState>>) -> Response {
    let Some(apps) = state.apps_state().cloned() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "apps manager is not initialized"}),
        );
    };
    let snapshot = crate::capabilities::build_snapshot(&apps).await;
    json_response(
        StatusCode::OK,
        json!({ "apps": snapshot.apps, "diagnostics": snapshot.diagnostics }),
    )
}

async fn capability_tools_handler(State(state): State<Arc<SharedState>>) -> Response {
    let Some(apps) = state.apps_state().cloned() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "apps manager is not initialized"}),
        );
    };
    let snapshot = crate::capabilities::build_snapshot(&apps).await;
    json_response(
        StatusCode::OK,
        json!({ "tools": snapshot.tools, "diagnostics": snapshot.diagnostics }),
    )
}

async fn capability_calls_handler() -> Response {
    let calls = crate::capabilities::call_log::read_recent(100).await;
    json_response(StatusCode::OK, json!({ "calls": calls }))
}

async fn capability_tool_call_handler(
    State(state): State<Arc<SharedState>>,
    headers: HeaderMap,
    Path(tool_id): Path<String>,
    axum::extract::Json(body): axum::extract::Json<crate::capabilities::CapabilityCallRequest>,
) -> Response {
    let Some(apps) = state.apps_state().cloned() else {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "apps manager is not initialized"}),
        );
    };
    let caller = capability_caller_from_headers(&headers, "http");
    let outcome = crate::capabilities::call_tool(apps, &tool_id, body, caller).await;
    let status = if outcome.ok {
        StatusCode::OK
    } else if outcome.requires_confirmation {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };
    json_response(status, json!(outcome))
}

fn capability_caller_from_headers(
    headers: &HeaderMap,
    source: &str,
) -> crate::capabilities::CallerContext {
    let client_id = headers
        .get("x-ivnc-client-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("anonymous")
        .to_string();
    let session_id = headers
        .get("x-ivnc-session-id")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("session_{}", uuid::Uuid::new_v4()));
    crate::capabilities::CallerContext {
        client_id,
        session_id,
        user: None,
        source: source.to_string(),
    }
}

fn proxy_json_response(status: StatusCode, body: serde_json::Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn json_response(status: StatusCode, body: serde_json::Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value.and_then(|v| {
        let trimmed = v.trim().to_string();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    })
}

async fn proxy_status_handler(State(state): State<Arc<SharedState>>) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    proxy_json_response(StatusCode::OK, json!(state.proxy_panel.status()))
}

async fn proxy_restart_handler(State(state): State<Arc<SharedState>>) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    match state.proxy_panel.restart().await {
        Ok(pid) => proxy_json_response(StatusCode::OK, json!({"ok": true, "pid": pid})),
        Err(err) => proxy_json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": err}),
        ),
    }
}

async fn proxy_start_handler(State(state): State<Arc<SharedState>>) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    match state.proxy_panel.start().await {
        Ok(pid) => proxy_json_response(StatusCode::OK, json!({"ok":true, "pid":pid})),
        Err(error) => proxy_json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"ok":false, "error":error}),
        ),
    }
}

async fn proxy_panel_root_handler(State(state): State<Arc<SharedState>>) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .header(header::LOCATION, "/proxy/")
        .body(Body::empty())
        .unwrap()
}

async fn proxy_panel_handler(
    State(state): State<Arc<SharedState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    proxy_to_miao(state, method, uri, headers, body, true).await
}

async fn proxy_panel_ws_handler(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    mut headers: HeaderMap,
    ws: WebSocketUpgrade,
    uri: Uri,
) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    if let Err(err) = state.proxy_panel.require_running() {
        return proxy_json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"ok": false, "error": err}),
        );
    }

    let path_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    let upstream_path = path_query.strip_prefix("/proxy-ws").unwrap_or(path_query);
    let upstream_path = if upstream_path.is_empty() {
        "/"
    } else {
        upstream_path
    };
    let upstream = format!(
        "ws://127.0.0.1:{}{}",
        state.proxy_panel.port(),
        upstream_path
    );

    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = upstream.into_client_request().unwrap();
    let cookies = MiaoCookieScope::new(&headers);
    state.auth.strip_cookie(&mut headers);
    cookies.prepare_upstream(&mut headers);
    for name in [header::HOST, header::ORIGIN, header::COOKIE] {
        if let Some(value) = headers.get(&name) {
            request.headers_mut().insert(name, value.clone());
        }
    }
    let upstream_socket = match tokio_tungstenite::connect_async_with_config(request, None, true)
        .await
    {
        Ok((socket, _)) => socket,
        Err(error) => {
            let status = match &error {
                tokio_tungstenite::tungstenite::Error::Http(response) => response.status(),
                _ => StatusCode::BAD_GATEWAY,
            };
            return proxy_json_response(
                status,
                json!({"ok":false,"error":"Miao websocket authentication or connection failed"}),
            );
        }
    };
    ws.on_upgrade(move |socket| async move {
        auth.run(proxy_miao_websocket(socket, upstream_socket))
            .await;
    })
    .into_response()
}

pub(super) fn is_miao_request(path: &str, headers: &HeaderMap) -> bool {
    if path == "/proxy" || path.starts_with("/proxy/") || path.starts_with("/proxy-ws/") {
        return true;
    }
    let referer_from_proxy = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Uri>().ok())
        .is_some_and(|uri| uri.path().starts_with("/proxy/"));
    path.starts_with("/_next/")
        || path.starts_with("/miao-inject/")
        || (path.starts_with("/api/")
            && referer_from_proxy
            && !is_console_management_path(path)
            && path != "/api/change-password"
            && !path.starts_with("/api/settings/")
            && !path.starts_with("/api/proxy/"))
}

async fn proxy_panel_absolute_path_middleware(
    State(state): State<Arc<SharedState>>,
    req: Request<Body>,
    next: middleware::Next,
) -> Response {
    let path = req.uri().path();
    // Explicit /proxy routes still dispatch through their own handlers.
    let should_proxy = path != "/proxy"
        && !path.starts_with("/proxy/")
        && !path.starts_with("/proxy-ws/")
        && is_miao_request(path, req.headers());

    if !should_proxy {
        return next.run(req).await;
    }

    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }

    let (parts, body) = req.into_parts();
    proxy_to_miao(state, parts.method, parts.uri, parts.headers, body, false).await
}

async fn proxy_to_miao(
    state: Arc<SharedState>,
    method: Method,
    uri: Uri,
    mut headers: HeaderMap,
    body: Body,
    strip_proxy_prefix: bool,
) -> Response {
    if !state.config.ui_features.proxy_enabled {
        return proxy_disabled_response();
    }
    if let Err(err) = state.proxy_panel.require_running() {
        if method == Method::GET && (uri.path() == "/proxy/" || uri.path() == "/proxy") {
            return proxy_stopped_response();
        }
        return proxy_json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"ok": false, "error": err}),
        );
    }

    let path_query = uri.path_and_query().map(|pq| pq.as_str()).unwrap_or("/");
    let upstream_path = if strip_proxy_prefix {
        path_query.strip_prefix("/proxy").unwrap_or(path_query)
    } else {
        path_query
    };
    let upstream_path = if upstream_path.is_empty() {
        "/"
    } else {
        upstream_path
    };
    let upstream = format!(
        "http://127.0.0.1:{}{}",
        state.proxy_panel.port(),
        upstream_path
    );

    let client = match reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()
    {
        Ok(client) => client,
        Err(err) => {
            return proxy_json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"ok": false, "error": format!("proxy client error: {}", err)}),
            )
        }
    };

    let body_bytes = match to_bytes(body, 32 * 1024 * 1024).await {
        Ok(bytes) => bytes,
        Err(err) => {
            return proxy_json_response(
                StatusCode::BAD_REQUEST,
                json!({"ok": false, "error": format!("request body error: {}", err)}),
            )
        }
    };

    let cookies = MiaoCookieScope::new(&headers);
    state.auth.strip_cookie(&mut headers);
    cookies.prepare_upstream(&mut headers);
    let mut req = client.request(method, upstream).body(body_bytes);
    for (name, value) in headers.iter() {
        // Preserve Host and Origin together for Miao's same-origin checks.
        // iVnc's Basic credentials are not upstream Miao credentials.
        if name == header::AUTHORIZATION
            || name == header::CONTENT_LENGTH
            || name == header::CONNECTION
            || name == header::ACCEPT_ENCODING
            || name == header::TRANSFER_ENCODING
            || name == header::UPGRADE
            || name == header::TRAILER
            || name == header::TE
            || name == header::PROXY_AUTHORIZATION
            || name == header::PROXY_AUTHENTICATE
            || name.as_str() == "x-ivnc-csrf"
        {
            continue;
        }
        req = req.header(name, value);
    }

    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let headers = resp.headers().clone();
            let mut bytes = match resp.bytes().await {
                Ok(bytes) => bytes,
                Err(err) => {
                    return proxy_json_response(
                        StatusCode::BAD_GATEWAY,
                        json!({"ok": false, "error": format!("upstream read error: {}", err)}),
                    )
                }
            };
            let is_html = headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .map(|value| value.contains("text/html"))
                .unwrap_or(false);
            if strip_proxy_prefix && is_html {
                bytes = inject_proxy_panel_rewrite(bytes);
            }
            let mut builder = Response::builder().status(status);
            for (name, value) in headers.iter() {
                if name == header::SET_COOKIE {
                    if !state.auth.is_own_cookie(value) {
                        if let Some(value) = cookies.downstream_cookie(value) {
                            builder = builder.header(name, value);
                        }
                    }
                    continue;
                }
                if name == header::CONTENT_LENGTH
                    || name == header::CONNECTION
                    || name == header::TRANSFER_ENCODING
                    || name == header::UPGRADE
                    || name == header::TRAILER
                    || name == header::TE
                    || name == header::PROXY_AUTHENTICATE
                {
                    continue;
                }
                builder = builder.header(name, value);
            }
            builder.body(Body::from(bytes)).unwrap()
        }
        Err(err) => proxy_json_response(
            StatusCode::BAD_GATEWAY,
            json!({"ok": false, "error": format!("upstream proxy error: {}", err)}),
        ),
    }
}

fn proxy_disabled_response() -> Response {
    proxy_json_response(
        StatusCode::NOT_FOUND,
        json!({"ok": false, "error": "proxy disabled"}),
    )
}

fn proxy_stopped_response() -> Response {
    Response::builder().status(StatusCode::SERVICE_UNAVAILABLE)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Miao</title></head>
<body style="font:16px system-ui;margin:3rem;line-height:1.7"><h1>Miao</h1><p id="message">Miao 已停止或正在启动。访问面板不会自动启动服务。<br>Miao is stopped or starting. Opening this page does not start the service.</p>
<button id="start" type="button">启动 Miao / Start Miao</button> <a href="/console" target="_top">应用列表 / Applications</a>
<script>document.getElementById('start').onclick=async function(){this.disabled=true;try{await import('/auth-client.js');await window.__ivncAuthReady;const r=await fetch('/api/proxy/start',{method:'POST'});const d=await r.json();if(!r.ok)throw Error(d.error||'Start failed');location.reload()}catch(e){document.getElementById('message').textContent=e.message;this.disabled=false}};</script></body></html>"#)).unwrap()
}

async fn proxy_miao_websocket(
    client_socket: AxumWebSocket,
    upstream_socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
    use futures::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as TungsteniteMessage;

    let (mut client_tx, mut client_rx) = client_socket.split();
    let (mut upstream_tx, mut upstream_rx) = upstream_socket.split();

    loop {
        tokio::select! {
            msg = client_rx.next() => {
                let Some(Ok(msg)) = msg else { break; };
                let upstream_msg = match msg {
                    AxumWsMessage::Text(text) => TungsteniteMessage::Text(text.to_string().into()),
                    AxumWsMessage::Binary(data) => TungsteniteMessage::Binary(data.to_vec().into()),
                    AxumWsMessage::Ping(data) => TungsteniteMessage::Ping(data.to_vec().into()),
                    AxumWsMessage::Pong(data) => TungsteniteMessage::Pong(data.to_vec().into()),
                    AxumWsMessage::Close(frame) => {
                        let _ = upstream_tx.send(TungsteniteMessage::Close(frame.map(|frame| {
                            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                                code: frame.code.into(),
                                reason: frame.reason.to_string().into(),
                            }
                        }))).await;
                        break;
                    }
                };
                if upstream_tx.send(upstream_msg).await.is_err() {
                    break;
                }
            }
            msg = upstream_rx.next() => {
                let Some(Ok(msg)) = msg else { break; };
                let client_msg = match msg {
                    TungsteniteMessage::Text(text) => AxumWsMessage::Text(text.to_string().into()),
                    TungsteniteMessage::Binary(data) => AxumWsMessage::Binary(data.to_vec().into()),
                    TungsteniteMessage::Ping(data) => AxumWsMessage::Ping(data.to_vec().into()),
                    TungsteniteMessage::Pong(data) => AxumWsMessage::Pong(data.to_vec().into()),
                    TungsteniteMessage::Close(frame) => {
                        let _ = client_tx.send(AxumWsMessage::Close(frame.map(|frame| {
                            axum::extract::ws::CloseFrame {
                                code: frame.code.into(),
                                reason: frame.reason.to_string().into(),
                            }
                        }))).await;
                        break;
                    }
                    TungsteniteMessage::Frame(_) => continue,
                };
                if client_tx.send(client_msg).await.is_err() {
                    break;
                }
            }
        }
    }
}

fn inject_proxy_panel_rewrite(bytes: Bytes) -> Bytes {
    const SCRIPT: &str = r#"<script>
(() => {
  if (window.__ivncProxyPanelRewrite) return;
  window.__ivncProxyPanelRewrite = true;
  const mapPath = (value) => {
    if (typeof value !== "string") return value;
    if (value.startsWith("/api/") || value === "/favicon.svg" || value === "/login" || value.startsWith("/dashboard")) {
      return `/proxy${value}`;
    }
    return value;
  };
  const nativeFetch = window.fetch.bind(window);
  const checkResponse = response => {
    if (response.status === 401 && response.headers.get("x-ivnc-auth") === "required") {
      try {
        if (typeof window.top.__ivncRequireLogin === "function") window.top.__ivncRequireLogin();
        else window.top.location.replace("/auth/login?next=" + encodeURIComponent(window.top.location.pathname + window.top.location.search));
      } catch (_) { window.location.replace("/auth/login"); }
    }
    return response;
  };
  window.fetch = (input, init) => {
    if (typeof input === "string") return nativeFetch(mapPath(input), init).then(checkResponse);
    if (input instanceof Request) {
      const url = new URL(input.url);
      if (url.origin !== window.location.origin) return nativeFetch(input, init);
      const mapped = mapPath(`${url.pathname}${url.search}`);
      if (mapped !== `${url.pathname}${url.search}`) {
        input = new Request(mapped, input);
      }
    }
    return nativeFetch(input, init).then(checkResponse);
  };
  const NativeWebSocket = window.WebSocket;
  window.WebSocket = function(url, protocols) {
    try {
      const parsed = new URL(String(url), window.location.href);
      if (parsed.host === window.location.host && parsed.pathname.startsWith("/api/")) {
        const scheme = window.location.protocol === "https:" ? "wss:" : "ws:";
        url = `${scheme}//${window.location.host}/proxy-ws${parsed.pathname}${parsed.search}`;
      }
    } catch (_) {}
    return protocols ? new NativeWebSocket(url, protocols) : new NativeWebSocket(url);
  };
  window.WebSocket.prototype = NativeWebSocket.prototype;
  Object.setPrototypeOf(window.WebSocket, NativeWebSocket);
})();
</script>"#;

    let Ok(mut html) = String::from_utf8(bytes.to_vec()) else {
        return bytes;
    };
    if html.contains("__ivncProxyPanelRewrite") {
        return Bytes::from(html);
    }
    html = html.replace("href=\"/favicon.svg\"", "href=\"/proxy/favicon.svg\"");
    if let Some(index) = html.find("<head>") {
        html.insert_str(index + "<head>".len(), SCRIPT);
    } else {
        html.insert_str(0, SCRIPT);
    }
    Bytes::from(html)
}

// ============================================================================
// Force Update Feature
// ============================================================================

/// Public build version information
#[derive(Serialize, Clone)]
struct PublicVersionInfo {
    version: String,
    git_commit: String,
    git_commit_short: String,
    git_message: String,
}

/// Upgrade log entry for WebSocket streaming
#[derive(Clone, Serialize)]
struct UpgradeLogEntry {
    step: u8,
    total_steps: u8,
    message: String,
    level: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<u8>, // 0-100
}

impl UpgradeLogEntry {
    fn new(step: u8, level: &'static str, message: impl Into<String>) -> Self {
        Self {
            step,
            total_steps: 10,
            level,
            message: message.into(),
            progress: None,
        }
    }
}

fn release_arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

/// GET /version - Public build version information
async fn public_version_handler() -> axum::Json<PublicVersionInfo> {
    let git_commit = option_env!("IVNC_BUILD_GIT_COMMIT")
        .unwrap_or("unknown")
        .to_string();
    let git_commit_short = if git_commit.len() >= 7 {
        git_commit[..7].to_string()
    } else {
        git_commit.clone()
    };
    axum::Json(PublicVersionInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        git_commit,
        git_commit_short,
        git_message: option_env!("IVNC_BUILD_GIT_MESSAGE")
            .unwrap_or("unknown")
            .to_string(),
    })
}

/// GET /api/version - Check for updates
async fn get_version_handler() -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        axum::Json(github_update::check_version().await),
    )
}

/// POST /api/restart - Restart iVNC without upgrading
async fn restart_handler(State(state): State<Arc<SharedState>>) -> Response {
    match request_process_restart(&state).await {
        Ok(mode) => proxy_json_response(StatusCode::OK, json!({"ok": true, "mode": mode})),
        Err(err) => proxy_json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"ok": false, "error": err}),
        ),
    }
}

/// POST /api/shutdown - Use the normal main-loop cleanup, then exit successfully.
async fn shutdown_handler(State(state): State<Arc<SharedState>>) -> Response {
    if !state.has_shutdown_flag() {
        return proxy_json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"ok": false, "error": "shutdown flag is not initialized"}),
        );
    }
    info!("Graceful shutdown requested through web settings");
    tokio::spawn(async move {
        // Give the accepted response time to reach the browser before the main
        // loop begins closing applications and the async runtime.
        tokio::time::sleep(Duration::from_millis(250)).await;
        state.request_shutdown();
    });
    proxy_json_response(
        StatusCode::ACCEPTED,
        json!({"ok": true, "mode": "shutdown"}),
    )
}

/// GET /api/upgrade/ws - WebSocket upgrade endpoint
#[derive(Default, Deserialize)]
struct UpgradeOptions {
    github_proxy: Option<String>,
}

async fn upgrade_ws_handler(
    State(state): State<Arc<SharedState>>,
    Extension(auth): Extension<AuthContext>,
    Query(options): Query<UpgradeOptions>,
    ws: WebSocketUpgrade,
) -> Result<Response, Response> {
    // Validate before accepting the socket or starting any upgrade side effects.
    let proxy = options
        .github_proxy
        .as_deref()
        .map(GithubProxy::parse)
        .transpose()
        .map_err(|error| proxy_json_response(StatusCode::BAD_REQUEST, json!({"error": error})))?;
    Ok(ws.on_upgrade(move |socket| async move {
        auth.run(handle_upgrade_websocket(socket, state, proxy))
            .await;
    }))
}

/// Keep ownership of the upgrade in the task even if the browser disconnects.
async fn handle_upgrade_websocket(
    mut socket: AxumWebSocket,
    state: Arc<SharedState>,
    proxy: Option<GithubProxy>,
) {
    use futures::SinkExt;

    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    if let Some(upgrade) = Upgrade::begin(state, tx).await {
        tokio::spawn(async move {
            if let Err((step, error)) = upgrade.perform(proxy).await {
                warn!("升级失败: {error}");
                upgrade.send(step, "error", error).await;
            }
        });
    }
    while let Some(entry) = rx.recv().await {
        let json = serde_json::to_string(&entry).unwrap_or_default();
        if socket.send(AxumWsMessage::Text(json.into())).await.is_err() {
            break;
        }
    }
    let _ = socket.close().await;
}

struct Upgrade {
    state: Arc<SharedState>,
    tx: tokio::sync::mpsc::Sender<UpgradeLogEntry>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl Upgrade {
    async fn begin(
        state: Arc<SharedState>,
        tx: tokio::sync::mpsc::Sender<UpgradeLogEntry>,
    ) -> Option<Self> {
        let Ok(guard) = state.upgrade_lock.clone().try_lock_owned() else {
            let error = UpgradeLogEntry::new(0, "error", "已有升级正在进行，请稍后再试");
            let _ = tx.send(error).await;
            return None;
        };
        Some(Self {
            state,
            tx,
            _guard: guard,
        })
    }

    async fn send(&self, step: u8, level: &'static str, message: impl Into<String>) {
        let _ = self
            .tx
            .send(UpgradeLogEntry::new(step, level, message))
            .await;
    }

    async fn perform(&self, proxy: Option<GithubProxy>) -> Result<(), (u8, String)> {
        let arch = release_arch().ok_or_else(|| (1, "不支持的系统架构".into()))?;
        let install = current_install_path().map_err(|e| (1, format!("定位当前程序失败: {e}")))?;
        self.send(
            1,
            "success",
            format!("系统架构: {arch}，当前程序: {}", install.display()),
        )
        .await;

        let url = github_update::binary_url(arch);
        self.send(2, "info", format!("下载地址: {url}")).await;
        if let Some(proxy) = &proxy {
            self.send(
                2,
                "info",
                format!("优先使用 GitHub 代理: {}", proxy.prefix()),
            )
            .await;
        }

        let client =
            github_update::client().map_err(|e| (3, format!("创建 HTTP 客户端失败: {e}")))?;
        let dir = crate::paths::private_temp_dir(install.parent().unwrap())
            .map_err(|e| (3, format!("创建升级临时目录失败: {e}")))?;
        let size = github_update::download(
            &client,
            &url,
            &dir.path().join("ivnc"),
            proxy.as_ref(),
            |event| async move {
                let (message, level, progress) = upgrade_download_log(event);
                let mut entry = UpgradeLogEntry::new(3, level, message);
                entry.progress = progress;
                let _ = self.tx.send(entry).await;
            },
        )
        .await
        .map_err(|e| (3, format!("下载失败: {e}")))?;
        self.send(
            3,
            "success",
            format!("下载完成，文件大小: {} MB", size / 1024 / 1024),
        )
        .await;

        self.install(&install, dir, Duration::from_secs(30)).await?;

        self.send(9, "info", "准备重启服务...").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.send(10, "info", "重启服务...").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mode = request_process_restart(&self.state)
            .await
            .map_err(|e| (10, format!("重启失败: {e}")))?;
        self.send(10, "success", format!("重启已触发: {mode}"))
            .await;
        Ok(())
    }

    async fn install(
        &self,
        install: &StdPath,
        dir: tempfile::TempDir,
        timeout: Duration,
    ) -> Result<(), (u8, String)> {
        use std::os::unix::fs::PermissionsExt;

        let candidate = dir.path().join("ivnc");
        // download() has already checked the ELF header, architecture and size.
        self.send(4, "info", "设置执行权限...").await;
        tokio::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755))
            .await
            .map_err(|e| (4, format!("设置权限失败: {e}")))?;

        self.send(5, "info", "验证版本并试运行新程序...").await;
        check_upgrade(&candidate, timeout).await.map_err(|e| {
            (
                5,
                format!("新版本无法在这台机器上启动，已保留当前版本：{e}"),
            )
        })?;
        self.send(5, "success", "新版本启动自检通过").await;

        self.send(6, "info", "保存运行中的应用状态...").await;
        if let Some(apps) = self.state.apps_state() {
            if let Err(e) = apps.save_running_state().await {
                warn!("Failed to save running apps state: {e}");
                self.send(6, "warning", format!("保存应用状态失败: {e}"))
                    .await;
            }
        }

        self.send(7, "info", "备份当前版本...").await;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut backup = install.as_os_str().to_owned();
        backup.push(format!(".backup-{ts}"));
        tokio::fs::copy(install, backup)
            .await
            .map_err(|e| (7, format!("备份失败: {e}")))?;
        cleanup_old_backups(install).await;

        self.send(8, "info", "替换程序文件...").await;
        tokio::fs::rename(candidate, install)
            .await
            .map_err(|e| (8, format!("移动新文件失败: {e}")))?;
        self.send(8, "success", "文件替换完成").await;
        Ok(())
    }
}

// pre_exec must only use async-signal-safe operations. Mark descriptors instead
// of closing Rust's own pipe for reporting exec errors.
fn upgrade_close_on_exec(limit: i32) -> std::io::Result<()> {
    use std::io::Error;
    unsafe {
        let flags = libc::CLOSE_RANGE_CLOEXEC;
        if libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, flags) == 0 {
            return Ok(());
        }
        // CLOSE_RANGE_CLOEXEC requires Linux 5.11.
        if limit < 0 {
            return Err(Error::last_os_error());
        }
        for fd in 3..limit {
            if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                let e = Error::last_os_error();
                if e.raw_os_error() != Some(libc::EBADF) {
                    return Err(e);
                }
            }
        }
    }
    Ok(())
}

// Keep draining noisy candidates. A single iVnc dependency diagnostic includes
// every missing soname and a complete shell command, often over 300 characters.
const UPGRADE_LINE_BYTES: usize = 4096;

async fn read_upgrade_stderr(
    mut stderr: tokio::process::ChildStderr,
    line: &mut Vec<u8>,
) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;
    let mut buf = [0; 4096];
    let mut newline = true;
    loop {
        let n = stderr.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        for &byte in &buf[..n] {
            if matches!(byte, b'\n' | b'\r') {
                newline = true;
            } else if !newline || !byte.is_ascii_whitespace() {
                if newline {
                    line.clear();
                    newline = false;
                }
                if line.len() < UPGRADE_LINE_BYTES {
                    line.push(byte);
                }
            }
        }
    }
}

async fn check_upgrade(candidate: &StdPath, timeout: Duration) -> Result<(), String> {
    use std::process::Stdio;
    use tokio::time::{timeout_at, Instant};

    let deadline = Instant::now() + timeout;
    let fd_limit = unsafe { libc::sysconf(libc::_SC_OPEN_MAX) } as i32;
    for flag in ["--version", "--self-test"] {
        let mut command = tokio::process::Command::new(candidate);
        let _scratch = crate::paths::self_test_environment(|key, value| {
            if let Some(path) = value {
                command.env(key, path);
            } else {
                command.env_remove(key);
            }
        })
        .map_err(|e| format!("创建自检目录失败: {e}"))?;
        // --version can fail in the pre-loader before we reach --self-test.
        command.env("IVNC_UPGRADE_CHECK", "1").arg(flag);
        if flag == "--self-test" {
            command.args(std::env::args_os().skip(1));
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        unsafe {
            command.pre_exec(move || upgrade_close_on_exec(fd_limit));
        }
        let mut child = command.spawn().map_err(|e| format!("{flag}: {e}"))?;
        let group = child.id().unwrap() as i32;
        let mut line = Vec::new();
        let read = read_upgrade_stderr(child.stderr.take().unwrap(), &mut line);
        let result = timeout_at(deadline, async { tokio::try_join!(child.wait(), read) }).await;
        // A descendant can still be alive even if the group leader closed its pipes.
        unsafe { libc::kill(-group, libc::SIGKILL) };
        let failure = match result {
            Ok(Ok((status, ()))) if status.success() => continue,
            Ok(Ok((status, ()))) => status.to_string(),
            Ok(Err(e)) => {
                let _ = child.wait().await;
                e.to_string()
            }
            Err(_) => {
                let _ = child.wait().await;
                format!("验证超时（{} 秒）", timeout.as_secs_f32())
            }
        };
        let limit = if line.starts_with(b"iVnc ") {
            UPGRADE_LINE_BYTES
        } else {
            300
        };
        let reason: String = String::from_utf8_lossy(&line)
            .trim()
            .chars()
            .take(limit)
            .collect();
        return Err(format!("{flag} {failure} {reason}").trim_end().to_owned());
    }
    Ok(())
}

fn upgrade_download_log(event: DownloadEvent) -> (String, &'static str, Option<u8>) {
    match event {
        DownloadEvent::Attempt { source } => {
            (format!("正在通过 {} 下载...", source), "info", Some(0))
        }
        DownloadEvent::Fallback {
            source,
            next,
            error,
        } => (
            format!(
                "{} 下载失败: {}；正在切换到 {} 重试...",
                source, error, next
            ),
            "warning",
            Some(0),
        ),
        DownloadEvent::Progress {
            source,
            downloaded,
            total,
        } => {
            let progress = total
                .filter(|size| *size > 0)
                .map(|size| (downloaded.saturating_mul(100) / size).min(100) as u8);
            let message = match total {
                Some(size) => format!(
                    "{} 下载中... {}/{} MB",
                    source,
                    downloaded / 1024 / 1024,
                    size / 1024 / 1024
                ),
                None => format!("{} 下载中... {} MB", source, downloaded / 1024 / 1024),
            };
            (message, "progress", progress)
        }
    }
}

async fn request_process_restart(state: &SharedState) -> Result<&'static str, String> {
    if current_process_in_systemd_service("ivnc") {
        match try_restart_systemd_no_block("ivnc").await {
            Ok(()) => return Ok("systemd"),
            Err(err) => {
                log::warn!(
                    "systemd restart unavailable, falling back to self restart: {}",
                    err
                );
            }
        }
    }

    if !state.has_shutdown_flag() {
        return Err("shutdown flag is not initialized".to_string());
    }

    schedule_self_restart()?;
    if !state.request_shutdown() {
        return Err("failed to request graceful shutdown".to_string());
    }
    Ok("self")
}

/// Ask systemd to restart without waiting for this process to stop.
async fn try_restart_systemd_no_block(service_name: &str) -> Result<(), String> {
    let output = tokio::process::Command::new("systemctl")
        .args(["--no-block", "restart", service_name])
        .output()
        .await
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.is_empty() {
            Err(format!("systemctl exited with {}", output.status))
        } else {
            Err(stderr)
        }
    }
}

fn schedule_self_restart() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let binary = current_install_path()?;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let mut command = std::process::Command::new("sh");
    crate::uplink::devices::prepare_self_restart(&mut command);
    command
        .arg("-c")
        .arg("parent=$1; shift; i=0; while kill -0 \"$parent\" 2>/dev/null && [ \"$i\" -lt 30 ]; do sleep 1; i=$((i + 1)); done; exec \"$0\" \"$@\"")
        .arg(&binary)
        .arg(std::process::id().to_string())
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    command
        .spawn()
        .map_err(|e| format!("failed to schedule self restart: {}", e))?;
    Ok(())
}

fn current_install_path() -> Result<PathBuf, String> {
    let mut candidates = Vec::new();

    if let Ok(path) = std::env::current_exe() {
        candidates.push(path.clone());
        if let Some(stripped) = strip_deleted_suffix(&path) {
            candidates.push(stripped);
        }
    }

    if let Some(arg0) = std::env::args_os().next() {
        candidates.extend(resolve_arg0_candidates(arg0));
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    Err("no existing iVNC binary path found".to_string())
}

fn resolve_arg0_candidates(arg0: std::ffi::OsString) -> Vec<PathBuf> {
    let path = PathBuf::from(&arg0);
    if path.is_absolute() {
        return vec![path];
    }

    if path.components().count() > 1 {
        return std::env::current_dir()
            .map(|cwd| vec![cwd.join(path)])
            .unwrap_or_default();
    }

    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .map(|dir| dir.join(&path))
                .collect()
        })
        .unwrap_or_default()
}

fn strip_deleted_suffix(path: &StdPath) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    raw.strip_suffix(" (deleted)").map(PathBuf::from)
}

fn current_process_in_systemd_service(service_name: &str) -> bool {
    let service = format!("{}.service", service_name);
    std::fs::read_to_string("/proc/self/cgroup")
        .map(|content| content.lines().any(|line| line.contains(&service)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{
        host_header_is_loopback, is_console_management_path, shutdown_handler,
        state_change_needs_same_origin, upgrade_download_log, worker_path_allowed, DownloadEvent,
        SharedState, State, StatusCode,
    };

    #[test]
    fn ipv4_response_requires_success_and_a_valid_address() {
        use super::parse_ipv4_response;

        assert_eq!(
            parse_ipv4_response(StatusCode::OK, "192.0.2.1\n").unwrap(),
            "192.0.2.1"
        );
        for body in ["error code: 1015", "<html>error</html>", "", "::1"] {
            assert!(parse_ipv4_response(StatusCode::OK, body).is_err());
        }
        assert!(parse_ipv4_response(StatusCode::TOO_MANY_REQUESTS, "192.0.2.1").is_err());
    }

    fn shutdown_test_state() -> std::sync::Arc<SharedState> {
        let mut config = crate::config::Config::default();
        config.http.basic_auth_password = "test-password".into();
        http_test_state(config)
    }

    fn http_test_state(config: crate::config::Config) -> std::sync::Arc<SharedState> {
        let (input_tx, _) = tokio::sync::mpsc::unbounded_channel();
        std::sync::Arc::new(SharedState::new(
            config.clone(),
            crate::config::ui::UiConfig::from_env(&config),
            input_tx,
            std::sync::Arc::new(crate::runtime_settings::RuntimeSettings::new(&config)),
            None,
            Some(false),
        ))
    }

    #[tokio::test]
    async fn market_and_installed_programs_require_manager_login_and_inventory_is_read_only() {
        use super::{
            downloads, header, AppsState, Body, Extension, HttpPeerAddr, Request, Service,
        };
        use crate::apps::app::{AppType, ManagedApp};
        use base64::{engine::general_purpose::STANDARD, Engine};

        let state = shutdown_test_state();
        let basic = format!(
            "Basic {}",
            STANDARD.encode(format!(":{}", state.config.http.basic_auth_password))
        );
        let apps = AppsState::for_test(None, None);
        apps.store
            .add(&ManagedApp::for_test("shared", AppType::DesktopApp))
            .unwrap();
        apps.remote
            .set_policy("shared", true, Some("share-password"))
            .unwrap();
        let token = apps
            .remote
            .authenticate("shared", "share-password")
            .unwrap();
        let peer = "127.0.0.1:1234".parse().unwrap();
        let socket = std::os::unix::net::UnixStream::pair().unwrap().0;
        let app = super::http_router(state, None, Some(apps))
            .layer(Extension(HttpPeerAddr(peer)))
            .layer(Extension(
                downloads::Connection::new(&socket, peer).unwrap(),
            ));
        let call = async |request: axum::http::request::Builder| {
            app.clone()
                .call(
                    request
                        .header(header::HOST, "localhost")
                        .header(header::ORIGIN, "http://localhost")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
        };
        for path in [
            "/api/market",
            "/api/market/install",
            "/api/market/adopt",
            "/api/market/sources",
            "/api/market/sources/preview",
            "/api/market/sources/refresh",
            "/api/market/sources/community",
            "/api/market/update",
        ] {
            let request = match path {
                "/api/market" => Request::get(path),
                "/api/market/sources/community" => Request::delete(path),
                _ => Request::post(path),
            };
            assert_eq!(call(request).await.status(), 401, "{path}");
            assert!(!worker_path_allowed(path));
            let remote = Request::get(format!("/remote/v1/apps/shared/data{path}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"));
            assert_eq!(call(remote).await.status(), 404);
        }
        let url = "/api/apps/installed?lang=zh";
        assert_eq!(call(Request::get(url)).await.status(), 401);
        let remote = Request::get("/remote/v1/apps/shared/data/api/apps/installed?lang=en")
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        assert_eq!(call(remote).await.status(), 404);
        assert!(!worker_path_allowed("/api/apps/installed"));
        assert_eq!(
            call(Request::post(url).header(header::AUTHORIZATION, &basic))
                .await
                .status(),
            405
        );
        let response = call(Request::get(url).header(header::AUTHORIZATION, basic)).await;
        assert_eq!(response.status(), 200);
        assert!(response.headers()[header::CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("no-store"));
        let body = super::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["apps"].is_array());
    }

    #[tokio::test]
    async fn default_password_restricts_password_ip_basic_and_remote_access_until_saved() {
        use super::{auth, header, Body, Request, Service};
        use base64::{engine::general_purpose::STANDARD, Engine};
        use serde_json::Value;
        use std::{fs, sync::Arc};

        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("access.json"),
            r#"{"enabled":true,"ip_allowlist":["127.0.0.1"]}"#,
        )
        .unwrap();
        let config = toml::from_str(
            r#"[http]
            basic_auth_user = "legacy"
            basic_auth_password = "mypasswd""#,
        )
        .unwrap();
        let mut state = http_test_state(config);
        Arc::get_mut(&mut state).unwrap().auth = Arc::new(auth::AuthStore::with_home(
            &state.config.http,
            home.path().into(),
            false,
        ));
        let app = super::http_router(state, None, None)
            .layer(super::Extension(super::TransportSecurity(false)))
            .layer(super::Extension(super::HttpPeerAddr(
                "127.0.0.1:1234".parse().unwrap(),
            )));
        let call = async |req: axum::http::request::Builder, body: &str, status: u16| {
            let req = req
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap();
            let response = app.clone().call(req).await.unwrap();
            assert_eq!(response.status(), status);
            let (parts, body) = response.into_parts();
            let bytes = super::to_bytes(body, 1024 * 1024).await.unwrap();
            (
                parts.headers,
                serde_json::from_slice::<Value>(&bytes).unwrap_or_default(),
            )
        };
        let basic = |user: &str, password: &str| {
            Request::get("/clients").header(
                header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(format!("{user}:{password}"))),
            )
        };
        let login = || Request::post("/auth/login");
        call(login(), r#"{"password":"wrong"}"#, 401).await;
        call(basic("legacy", "wrong"), "", 401).await;
        for (req, body) in [
            (login(), r#"{"password":"mypasswd"}"#),
            (login(), r#"{"username":"other","password":"mypasswd"}"#),
            (Request::post("/auth/auto-login"), "{}"),
        ] {
            let (headers, result) = call(req, body, 200).await;
            assert_eq!(result["password_change_required"], true);
            let cookie = headers[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap();
            let get = |path: &str| Request::get(path).header(header::COOKIE, cookie);
            let (_, session) = call(get("/auth/session"), "", 200).await;
            assert_eq!(session["password_change_required"], true);
            let (headers, _) =
                call(get("/?a=1").header(header::ACCEPT, "text/html"), "", 303).await;
            assert_eq!(headers[header::LOCATION], "/auth/login?next=%2F%3Fa%3D1");
            for req in [
                get("/api/apps").header(header::ACCEPT, "text/html"),
                get("/terminal/ws").header(header::UPGRADE, "websocket"),
                get("/webrtc/signaling").header(header::UPGRADE, "websocket"),
                get("/proxy/"),
            ] {
                assert_eq!(
                    call(req, "", 403).await.1["error"],
                    "password_change_required"
                );
            }
        }
        for req in [
            basic("", "mypasswd"),
            Request::post("/remote/v1/apps/x/authenticate"),
        ] {
            assert_eq!(
                call(req, "", 403).await.1["error"],
                "password_change_required"
            );
        }
        let change = || {
            Request::post("/api/change-password").header(
                header::AUTHORIZATION,
                format!("Basic {}", STANDARD.encode(":mypasswd")),
            )
        };
        let (_, rejected) = call(change(), r#"{"new_password":"mypasswd"}"#, 400).await;
        assert_eq!(rejected["error"], "default_password_forbidden");
        let path = home.path().join("password.json");
        fs::create_dir(&path).unwrap();
        let password = r#"{"new_password":"new:secret"}"#;
        assert_eq!(
            call(change(), password, 500).await.1["error"],
            "password_save_failed"
        );
        call(basic("other", "mypasswd"), "", 403).await;
        fs::remove_dir(path).unwrap();
        call(change(), password, 200).await;
        call(basic("legacy", "mypasswd"), "", 401).await;
        for user in ["", "other"] {
            call(basic(user, "new:secret"), "", 200).await;
        }
        let (_, result) = call(login(), r#"{"password":"new:secret"}"#, 200).await;
        assert_eq!(result["password_change_required"], false);
    }

    #[tokio::test]
    async fn clients_and_ws_config_share_the_embedded_ui_version() {
        let version = super::ui_version();
        assert_eq!(version.len(), 16);
        assert!(version.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(version, super::ui_version());

        let state = shutdown_test_state();
        let clients = super::clients_handler(State(state.clone())).await.0;
        let config = super::ws_config_handler(State(state), super::HeaderMap::new()).await;
        let body = super::to_bytes(config.into_body(), 64 * 1024)
            .await
            .unwrap();
        let config: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(clients["ui_version"], version);
        assert_eq!(config["ui_version"], version);
        assert!(clients.get("version").is_none());
        assert_eq!(config["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn abandoned_queued_probes_do_not_stop_the_accept_loop() {
        use super::{get, Router, TcpListener};
        use tokio::io::AsyncWriteExt;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(tokio::net::TcpStream::connect(addr).await.unwrap());
        let mut probe = tokio::net::TcpStream::connect(addr).await.unwrap();
        probe
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        drop(probe);

        let state = shutdown_test_state();
        let app = Router::new()
            .route("/health", get(super::health_handler))
            .with_state(state.clone());
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(super::Duration::from_secs(3))
            .build()
            .unwrap();
        tokio::select! {
            result = super::serve_connections(listener, app, state, None, false) => panic!("{result:?}"),
            response = client.get(format!("http://{addr}/health")).send() => {
                assert_eq!(response.unwrap().status(), StatusCode::OK);
            }
        }
    }

    #[tokio::test]
    async fn health_upgrade_closes_without_a_session_or_login() {
        use super::{auth, get, header, middleware, Router, TokioIo};
        use futures::StreamExt;
        use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

        let state = shutdown_test_state();
        let app = Router::new()
            .route("/health", get(super::health_handler))
            .layer(middleware::from_fn_with_state(
                state.clone(),
                auth::middleware,
            ))
            .with_state(state.clone());
        let (browser, server) = tokio::io::duplex(4096);
        let task = tokio::spawn(super::serve_http(
            TokioIo::new(server),
            app,
            "127.0.0.1:1234".parse().unwrap(),
            false,
            None,
        ));
        let mut request = "ws://localhost/health".into_client_request().unwrap();
        request
            .headers_mut()
            .insert(header::ORIGIN, "http://localhost".parse().unwrap());
        let (mut socket, _) = tokio_tungstenite::client_async(request, browser)
            .await
            .unwrap();
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
        task.await.unwrap();
        assert_eq!(state.webrtc_sessions(), 0);
    }

    #[tokio::test]
    async fn asset_validation_requires_access_and_only_static_files_can_be_cached() {
        use super::{auth, get, header, middleware, Body, Request, Router, Service};
        use base64::Engine;
        let state = shutdown_test_state();
        let http = &state.config.http;
        let credentials = base64::engine::general_purpose::STANDARD
            .encode(format!(":{}", http.basic_auth_password));
        let mut app = Router::new()
            .route("/", get(super::index_handler))
            .route("/auth/login", get(auth::login_page))
            .route("/auth/session", get(auth::status))
            .route("/ui-config", get(super::ui_config_handler))
            .fallback(super::embedded_fallback_handler)
            .layer(middleware::from_fn_with_state(
                state.clone(),
                auth::middleware,
            ))
            .layer(super::Extension(super::HttpPeerAddr(
                "127.0.0.1:1234".parse().unwrap(),
            )))
            .with_state(state);
        let get = |path: &str| {
            Request::get(path)
                .header(header::AUTHORIZATION, format!("Basic {credentials}"))
                .header(header::ACCEPT_ENCODING, "gzip")
        };
        for path in ["/", "/auth/login", "/auth/session", "/ui-config", "/sw.js"] {
            let response = app
                .call(get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "no-store, max-age=0"
            );
            assert!(!response.headers().contains_key(header::ETAG));
        }
        use crate::web::embedded_assets::{hashed_asset, WebAssets, IMMUTABLE};
        for entry in ["main", "ivnc-core", "auth-client", "login"] {
            let asset = WebAssets::iter()
                .find(|path| hashed_asset(path) == Some(entry))
                .unwrap();
            let path = format!("/{asset}");
            let response = app
                .call(get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], IMMUTABLE);
            let public = app
                .call(Request::get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            let expected = if matches!(entry, "login" | "auth-client") {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            };
            assert_eq!(public.status(), expected, "{path}");
        }
        for path in ["/assets/missing-X-y_z123.js", "/ivnc-core-12345678.js"] {
            let response = app
                .call(get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert!(response.headers()[header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("no-store"));
            assert!(!response.headers().contains_key(header::ETAG));
        }
        let path = "/ivnc-core.js";
        let response = app
            .call(get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-cache"
        );
        let tag = &response.headers()[header::ETAG];
        let validate = |request: axum::http::request::Builder| {
            request
                .header(header::IF_NONE_MATCH, tag)
                .body(Body::empty())
                .unwrap()
        };
        let hit = app.call(validate(get(path))).await.unwrap();
        assert_eq!(hit.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(hit.headers()[header::CACHE_CONTROL], "private, no-cache");
        let denied = app.call(validate(Request::get(path))).await.unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            denied.headers()[header::CACHE_CONTROL],
            "no-store, max-age=0"
        );
    }

    #[tokio::test]
    async fn web_root_never_caches_the_navigation_fallback_as_a_chunk() {
        use super::{header, Body, Request, Service};
        use crate::web::embedded_assets::{hashed_asset, WebAssets, IMMUTABLE};
        let mut app = super::static_files("web/ivnc/dist");
        let asset = WebAssets::iter()
            .find(|path| hashed_asset(path) == Some("ivnc-core"))
            .unwrap();
        for (path, status, policy) in [
            (format!("/{asset}"), StatusCode::OK, IMMUTABLE),
            (
                "/assets/missing-X-y_z123.js".into(),
                StatusCode::NOT_FOUND,
                "no-store, max-age=0",
            ),
            ("/sw.js".into(), StatusCode::OK, "no-store, max-age=0"),
        ] {
            let response = app
                .call(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::CACHE_CONTROL], policy);
        }
    }

    #[tokio::test]
    async fn im_routes_require_admin_and_same_origin_and_keep_settings_private() {
        use super::{header, Body, Extension, HttpPeerAddr, Request, Service, TransportSecurity};
        use base64::{engine::general_purpose::STANDARD, Engine};
        let mut config = crate::config::Config::default();
        config.agent.enabled = true;
        config.http.basic_auth_enabled = true;
        config.http.basic_auth_password = "test-password".into();
        let state = http_test_state(config);
        state.set_agent_store(std::sync::Arc::new(
            crate::agent::store::AgentStore::in_memory(),
        ));
        let app = super::http_router(state, None, None)
            .layer(Extension(TransportSecurity(false)))
            .layer(Extension(HttpPeerAddr("127.0.0.1:1234".parse().unwrap())));
        let basic = format!("Basic {}", STANDARD.encode(":test-password"));
        let call =
            async |mut builder: axum::http::request::Builder, authorized: bool, origin: &str| {
                if authorized {
                    builder = builder.header(header::AUTHORIZATION, &basic);
                }
                let req = builder
                    .header(header::HOST, "ivnc.lan")
                    .header(header::ORIGIN, origin)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap();
                app.clone().call(req).await.unwrap()
            };
        let base = "/api/agent/im";
        let bot = "/api/agent/im/telegram";
        let origin = "http://ivnc.lan";
        assert_eq!(call(Request::get(base), false, origin).await.status(), 401);
        let response = call(Request::get(base), true, origin).await;
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "no-store, max-age=0"
        );
        let data: serde_json::Value =
            serde_json::from_slice(&super::to_bytes(response.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(data["telegram"]["state"], "off");
        for request in [
            Request::post(bot),
            Request::put(bot),
            Request::delete(bot),
            Request::post(format!("{bot}/test")),
            Request::post(format!("{bot}/code")),
        ] {
            assert_eq!(
                call(request, true, "https://foreign.test").await.status(),
                403
            );
        }
        let response = call(Request::post(bot), true, origin).await;
        assert_eq!(response.status(), 400);
        let data: serde_json::Value =
            serde_json::from_slice(&super::to_bytes(response.into_body(), 4096).await.unwrap())
                .unwrap();
        assert_eq!(data["code"], "im_invalid");
    }

    #[tokio::test]
    async fn mcp_requires_its_own_key_and_serves_both_protocols_without_a_session() {
        use super::{header, Body, Extension, HttpPeerAddr, Request, Service, TransportSecurity};
        use base64::{engine::general_purpose::STANDARD, Engine};
        use serde_json::{json, Value};

        let mut config = crate::config::Config::default();
        config.agent.enabled = true;
        config.http.basic_auth_enabled = true;
        config.http.basic_auth_password = "test-password".into();
        let state = http_test_state(config);
        state.set_agent_store(std::sync::Arc::new(
            crate::agent::store::AgentStore::in_memory(),
        ));
        let router = super::http_router(state, None, None)
            .layer(Extension(TransportSecurity(false)))
            .layer(Extension(HttpPeerAddr("127.0.0.1:1234".parse().unwrap())));
        let call = async |request: axum::http::request::Builder, body: Value, status: u16| {
            let req = request
                .header(header::HOST, "ivnc.lan")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = router.clone().call(req).await.unwrap();
            let (parts, body) = response.into_parts();
            let bytes = super::to_bytes(body, 128 * 1024).await.unwrap();
            assert_eq!(parts.status, status, "{}", String::from_utf8_lossy(&bytes));
            assert!(!parts.headers.contains_key("mcp-session-id"));
            (
                parts.headers,
                serde_json::from_slice::<Value>(&bytes).unwrap_or_default(),
            )
        };

        let post = || Request::post("/mcp");
        call(post(), json!({}), 404).await;
        let basic = format!("Basic {}", STANDARD.encode(":test-password"));
        let api = "/api/agent/assistants";
        let (_, created) = call(
            Request::post(api).header(header::AUTHORIZATION, &basic),
            json!({"name":"Claude","apps":[]}),
            200,
        )
        .await;
        let bearer = format!("Bearer {}", created["key"].as_str().unwrap());
        let (headers, _) = call(
            Request::post("/auth/login").header(header::ORIGIN, "http://ivnc.lan"),
            json!({"password":"test-password"}),
            200,
        )
        .await;
        let cookie = headers[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let (_, list) = call(
            Request::get(api).header(header::COOKIE, cookie),
            json!({}),
            200,
        )
        .await;
        assert_eq!(list["assistants"], json!([created["assistant"]]));
        assert!(list["assistants"][0].get("digest").is_none());
        for request in [
            post(),
            post().header(header::AUTHORIZATION, "Bearer wrong"),
            post().header(header::COOKIE, cookie),
            post().header(header::AUTHORIZATION, &basic),
        ] {
            let (headers, _) = call(request, json!({}), 401).await;
            assert_eq!(headers[header::WWW_AUTHENTICATE], "Bearer");
        }
        let authorized = || post().header(header::AUTHORIZATION, &bearer);
        call(
            authorized().header(header::ORIGIN, "http://ivnc.lan"),
            json!({}),
            403,
        )
        .await;
        call(authorized(), json!("x".repeat(65536)), 413).await;
        call(
            Request::get("/api/agent/tasks").header(header::AUTHORIZATION, &bearer),
            json!({}),
            401,
        )
        .await;

        for version in ["2025-11-25", "2026-07-28"] {
            let rpc = async |method: &str, mut params: Value| {
                let mut req = authorized().header("MCP-Protocol-Version", version);
                if version == "2026-07-28" {
                    req = req.header("Mcp-Method", method);
                    if let Some(name) = params["name"].as_str() {
                        req = req.header("Mcp-Name", name);
                    }
                    params["_meta"] = json!({
                        "io.modelcontextprotocol/protocolVersion":version,
                        "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},
                        "io.modelcontextprotocol/clientCapabilities":{}
                    });
                }
                let (headers, body) = call(
                    req,
                    json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
                    200,
                )
                .await;
                assert_eq!(headers[header::CONTENT_TYPE], "application/json");
                assert!(body["error"].is_null(), "{body}");
                body["result"].clone()
            };
            if version == "2025-11-25" {
                let info = rpc("initialize", json!({"protocolVersion":version,"capabilities":{},"clientInfo":{"name":"test","version":"1"}})).await;
                assert_eq!(info["protocolVersion"], version);
            }
            let listed = rpc("tools/list", json!({})).await;
            let tools = listed["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 5);
            assert!(tools.iter().all(|t| t.get("outputSchema").is_none()));
            let result = rpc("tools/call", json!({"name":"list_apps","arguments":{}})).await;
            assert!(result.get("structuredContent").is_none());
            assert_eq!(result["content"].as_array().unwrap().len(), 1);
            assert_eq!(
                serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap())
                    .unwrap(),
                json!({"apps":[],"busy":false})
            );
            let error = rpc(
                "tools/call",
                json!({"name":"start_task","arguments":{"app":"mail","text":"read"}}),
            )
            .await;
            assert_eq!(error["isError"], true);
            assert!(error["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("app_not_allowed"));
        }
        let item = format!("{api}/{}", created["assistant"]["id"].as_str().unwrap());
        call(
            Request::post(format!("{item}/key")).header(header::AUTHORIZATION, &basic),
            json!({}),
            200,
        )
        .await;
        call(authorized(), json!({}), 401).await;
        call(
            Request::delete(item).header(header::AUTHORIZATION, &basic),
            json!({}),
            200,
        )
        .await;
        call(authorized(), json!({}), 404).await;
    }

    #[tokio::test]
    async fn ai_page_uses_login_and_is_hidden_when_disabled() {
        use super::{auth, get, header, middleware, Body, Request, Router, Service};
        for (enabled, login, expected) in [
            (false, true, StatusCode::NOT_FOUND),
            (true, true, StatusCode::SEE_OTHER),
            (true, false, StatusCode::OK),
        ] {
            let mut config = crate::config::Config::default();
            config.agent.enabled = enabled;
            config.http.basic_auth_enabled = login;
            config.ui_features.console_enabled = false;
            let state = http_test_state(config);
            let mut app = Router::new()
                .route("/ai", get(super::ai_handler))
                .route("/ai.html", get(super::ai_handler))
                .route("/api/agent/picture", get(crate::agent::api::picture))
                .route(
                    "/api/agent/picture/{task}/{number}",
                    get(crate::agent::api::picture),
                )
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    auth::middleware,
                ))
                .layer(middleware::from_fn_with_state(
                    state.clone(),
                    super::console_remote_access_middleware,
                ))
                .layer(middleware::from_fn(super::worker_boundary))
                .with_state(state);
            for path in ["/ai", "/ai.html"] {
                let req = Request::get(path)
                    .header(header::ACCEPT, "text/html")
                    .body(Body::empty())
                    .unwrap();
                let response = app.call(req).await.unwrap();
                assert_eq!(response.status(), expected);
                assert_eq!(
                    response.headers()[header::CACHE_CONTROL],
                    "no-store, max-age=0"
                );
                if expected == StatusCode::SEE_OTHER {
                    assert_eq!(
                        response.headers()[header::LOCATION],
                        format!("/auth/login?next=%2F{}", &path[1..])
                    );
                } else if expected == StatusCode::OK {
                    let body = super::to_bytes(response.into_body(), 64 * 1024)
                        .await
                        .unwrap();
                    assert!(String::from_utf8(body.to_vec())
                        .unwrap()
                        .contains("src=\"./ai-"));
                }
            }
            if login && enabled {
                for uri in ["/api/agent/picture", "/api/agent/picture/1/2"] {
                    let req = Request::get(uri).body(Body::empty()).unwrap();
                    assert_eq!(
                        app.call(req).await.unwrap().status(),
                        StatusCode::UNAUTHORIZED
                    );
                }
            }
        }
    }

    async fn window_preview(
        state: &std::sync::Arc<SharedState>,
        key: &str,
        since: Option<u64>,
    ) -> axum::response::Response {
        super::window_preview_handler(
            State(std::sync::Arc::clone(state)),
            axum::extract::Path(key.to_string()),
            axum::extract::Query(super::WindowPreviewQuery {
                w: Some(10_000),
                h: None,
                since,
            }),
        )
        .await
    }

    #[tokio::test]
    async fn window_preview_maps_compositor_replies_to_uncached_responses() {
        use crate::web::window_preview::{WindowPreviewReply, MAX_HEIGHT, MAX_WIDTH};
        let state = shutdown_test_state();
        let key = "00000000-0000-4000-8000-000000000001";
        let response = window_preview(&state, "not-a-key", None).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(state.window_previews.take().is_none());

        let loop_state = std::sync::Arc::clone(&state);
        let compositor = tokio::spawn(async move {
            for _ in 0..3 {
                let request = loop {
                    if let Some(request) = loop_state.window_previews.take() {
                        break request;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                };
                assert_eq!((request.width, request.height), (MAX_WIDTH, MAX_HEIGHT));
                let reply = match request.since {
                    Some(seq) => WindowPreviewReply::Unchanged {
                        seq,
                        minimized: true,
                    },
                    None if request.key.to_string().ends_with("01") => WindowPreviewReply::Frame {
                        width: 2,
                        height: 1,
                        pixels: vec![0, 0, 255, 0, 0, 255, 0, 0],
                        seq: 4,
                        minimized: false,
                    },
                    None => WindowPreviewReply::NotFound,
                };
                request.reply.send(reply).ok().unwrap();
            }
        });
        let frame = window_preview(&state, key, None).await;
        assert_eq!(frame.status(), StatusCode::OK);
        let headers = frame.headers();
        assert_eq!(headers["content-type"], "image/jpeg");
        assert_eq!(headers["cache-control"], "no-store");
        assert_eq!(headers["x-ivnc-preview-seq"], "4");
        assert_eq!(headers["x-ivnc-window-minimized"], "0");
        let body = super::to_bytes(frame.into_body(), 1 << 20).await.unwrap();
        assert_eq!(&body[..2], &[0xff, 0xd8]);

        let unchanged = window_preview(&state, key, Some(4)).await;
        assert_eq!(unchanged.status(), StatusCode::NO_CONTENT);
        assert_eq!(unchanged.headers()["x-ivnc-window-minimized"], "1");
        assert_eq!(unchanged.headers()["cache-control"], "no-store");

        let missing = window_preview(&state, "00000000-0000-4000-8000-000000000002", None).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        compositor.await.unwrap();
    }

    #[tokio::test]
    async fn window_preview_rejects_requests_when_the_queue_is_full() {
        let state = shutdown_test_state();
        let mut waiting = Vec::new();
        for n in 1..=4u128 {
            let (reply, receiver) = tokio::sync::oneshot::channel();
            let request = crate::web::window_preview::WindowPreviewRequest {
                key: uuid::Uuid::from_u128(n),
                width: 64,
                height: 64,
                since: None,
                reply,
            };
            assert!(state.window_previews.push(request).is_ok());
            waiting.push(receiver);
        }
        let response = window_preview(&state, "00000000-0000-4000-8000-000000000009", None).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "1");
    }

    #[tokio::test]
    async fn shutdown_rejects_an_uninitialized_main_loop() {
        let response = shutdown_handler(State(shutdown_test_state())).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn shutdown_acknowledges_before_requesting_normal_main_loop_exit() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let state = shutdown_test_state();
        let running = Arc::new(AtomicBool::new(true));
        state.set_shutdown_flag(Arc::clone(&running));
        let response = shutdown_handler(State(Arc::clone(&state))).await;
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        assert!(running.load(Ordering::SeqCst));
        let body = super::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"ok": true, "mode": "shutdown"})
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while running.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!running.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn upgrade_proxy_validation_preserves_auth_and_rejects_before_any_upgrade() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let state = shutdown_test_state();
        let running = std::sync::Arc::new(AtomicBool::new(true));
        state.set_shutdown_flag(std::sync::Arc::clone(&running));
        let app = super::Router::new()
            .route("/api/upgrade/ws", super::get(super::upgrade_ws_handler))
            .layer(super::middleware::from_fn_with_state(
                std::sync::Arc::clone(&state),
                super::auth::middleware,
            ))
            .with_state(std::sync::Arc::clone(&state));
        let listener = super::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(2))
            .build()
            .unwrap();
        let request = |proxy: &str| {
            client
                .get(format!("{origin}/api/upgrade/ws"))
                .query(&[("github_proxy", proxy)])
                .header("connection", "upgrade")
                .header("upgrade", "websocket")
                .header("sec-websocket-version", "13")
                .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        };
        assert_eq!(
            request("ftp://proxy.example/")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let authorize = |request: reqwest::RequestBuilder| {
            request.basic_auth("any", Some(&state.config.http.basic_auth_password))
        };
        assert_eq!(
            authorize(request("ftp://proxy.example/"))
                .header("origin", "http://foreign.example")
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        for proxy in [
            "",
            "ftp://proxy.example/",
            "https://user:secret@proxy.example/",
            "https://proxy.example/?key=value",
        ] {
            let response = authorize(request(proxy))
                .header("origin", &origin)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let body: serde_json::Value = response.json().await.unwrap();
            assert!(body["error"].as_str().unwrap().contains("GitHub"));
            assert!(running.load(Ordering::SeqCst));
        }
        server.abort();
    }

    fn fake_upgrade(script: &str) -> (tempfile::TempDir, std::path::PathBuf, tempfile::TempDir) {
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("ivnc");
        std::fs::write(&installed, "original").unwrap();
        let dir = crate::paths::private_temp_dir(root.path()).unwrap();
        std::fs::write(dir.path().join("ivnc"), format!("#!/bin/sh\n{script}\n")).unwrap();
        (root, installed, dir)
    }

    #[tokio::test]
    async fn upgrade_keeps_the_entire_install_command_even_for_version() {
        let reason = format!(
            "iVnc Missing: {} ; apt-get install -y dbus",
            "libexample.so.0 ".repeat(20)
        );
        let (_root, _installed, dir) = fake_upgrade(&format!(
            "test \"$1\" = --version && test \"$IVNC_UPGRADE_CHECK\" = 1 && echo '{reason}' >&2\nexit 1"
        ));
        use std::os::unix::fs::PermissionsExt;
        let candidate = dir.path().join("ivnc");
        std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755)).unwrap();
        let error = super::check_upgrade(&candidate, super::Duration::from_secs(2))
            .await
            .unwrap_err();
        assert!(error.ends_with(&reason), "{error}");
    }

    #[tokio::test]
    async fn upgrade_failure_leaves_program_untouched_and_reports_last_line() {
        use std::os::unix::fs::MetadataExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        for flag in ["--version", "--self-test"] {
            let (root, installed, dir) = fake_upgrade(&format!(
                r#"
                if [ "$1" = --version ] && [ "$1" != {flag} ]; then
                    echo v1; touch "$0.checked"; exit 0
                fi
                if [ "$1" = --self-test ]; then test -f "$0.checked" || exit 9; fi
                echo ignore >&2
                echo '{}' >&2
                exit 1"#,
                "错".repeat(400)
            ));
            let before = installed.metadata().unwrap();
            let state = shutdown_test_state();
            let running = std::sync::Arc::new(AtomicBool::new(true));
            state.set_shutdown_flag(running.clone());
            let upgrade = super::Upgrade::begin(state, tokio::sync::mpsc::channel(32).0)
                .await
                .unwrap();
            let (step, error) = upgrade
                .install(&installed, dir, super::Duration::from_secs(2))
                .await
                .unwrap_err();
            assert_eq!(step, 5);
            assert!(error.contains("新版本无法在这台机器上启动，已保留当前版本"));
            assert!(error.contains(flag) && !error.contains("ignore"), "{error}");
            assert_eq!(error.matches('错').count(), 300);
            assert!(running.load(Ordering::SeqCst));
            assert_eq!(std::fs::read(&installed).unwrap(), b"original");
            assert_eq!(installed.metadata().unwrap().ino(), before.ino());
            assert_eq!(
                installed.metadata().unwrap().modified().unwrap(),
                before.modified().unwrap()
            );
            assert_eq!(root.path().read_dir().unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn upgrade_timeout_kills_the_group_and_removes_the_candidate() {
        let (root, installed, dir) = fake_upgrade(
            r#"
            if [ "$1" = --version ]; then exit 0; fi
            sleep 60 &
            echo "$$ $!" > "${0%/*}/../pids"
            echo "$XDG_RUNTIME_DIR" > "${0%/*}/../scratch"
            echo stuck >&2
            wait"#,
        );
        let upgrade =
            super::Upgrade::begin(shutdown_test_state(), tokio::sync::mpsc::channel(32).0)
                .await
                .unwrap();
        let (_, error) = upgrade
            .install(&installed, dir, super::Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(error.contains("超时") && error.contains("stuck"), "{error}");
        let pids = std::fs::read_to_string(root.path().join("pids")).unwrap();
        for pid in pids.split_whitespace() {
            let alive = || {
                std::fs::read_to_string(format!("/proc/{pid}/stat"))
                    .is_ok_and(|stat| !stat.contains(") Z ") && !stat.contains(") X "))
            };
            for _ in 0..50 {
                if !alive() {
                    break;
                }
                tokio::time::sleep(super::Duration::from_millis(10)).await;
            }
            assert!(!alive(), "process {pid} survived");
        }
        assert_eq!(std::fs::read(&installed).unwrap(), b"original");
        let scratch = std::fs::read_to_string(root.path().join("scratch")).unwrap();
        assert!(!scratch.trim().is_empty() && !super::StdPath::new(scratch.trim()).exists());
        assert_eq!(root.path().read_dir().unwrap().count(), 3);
    }

    #[tokio::test]
    async fn concurrent_upgrade_rejected_while_first_installs_without_inheriting_sockets() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fd = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_DUPFD, 100) };
        assert!(fd >= 100);
        let _inheritable = unsafe { OwnedFd::from_raw_fd(fd) };
        let (root, installed, dir) = fake_upgrade(&format!(
            r#"
            test ! -e /proc/self/fd/{fd} || exit 1
            if [ "$1" = --version ]; then test "$#" = 1; exit; fi
            test "$1" = --self-test || exit 2
            printf '%s\0' "$@" > "${{0%/*}}/../arguments"
            while [ ! -f "${{0%/*}}/../go" ]; do sleep .01; done"#
        ));
        let state = shutdown_test_state();
        let (tx, mut first_logs) = tokio::sync::mpsc::channel(32);
        let upgrade = super::Upgrade::begin(state.clone(), tx).await.unwrap();
        let path = installed.clone();
        let first = tokio::spawn(async move {
            upgrade
                .install(&path, dir, super::Duration::from_secs(3))
                .await
        });
        while first_logs.recv().await.unwrap().step < 5 {}
        drop(first_logs);
        let (tx, mut second_logs) = tokio::sync::mpsc::channel(32);
        assert!(super::Upgrade::begin(state.clone(), tx).await.is_none());
        let entry = second_logs.recv().await.unwrap();
        assert_eq!(entry.level, "error");
        assert!(entry.step < entry.total_steps && entry.message.contains("已有升级"));
        assert!(second_logs.recv().await.is_none());
        std::fs::write(root.path().join("go"), "").unwrap();
        first.await.unwrap().unwrap();
        assert!(state.upgrade_lock.try_lock().is_ok());
        let expected: Vec<_> = std::iter::once(std::ffi::OsString::from("--self-test"))
            .chain(std::env::args_os().skip(1))
            .flat_map(|arg| arg.into_encoded_bytes().into_iter().chain([0]))
            .collect();
        assert_eq!(
            std::fs::read(root.path().join("arguments")).unwrap(),
            expected
        );
        assert!(std::fs::read_to_string(installed)
            .unwrap()
            .starts_with("#!/bin/sh"));
        let backup = root
            .path()
            .read_dir()
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("ivnc.backup-"))
            .unwrap();
        assert_eq!(std::fs::read(backup.path()).unwrap(), b"original");
    }

    #[test]
    fn upgrade_proxy_retry_logs_are_warnings_and_reset_download_progress() {
        let (message, level, progress) = upgrade_download_log(DownloadEvent::Fallback {
            source: "GitHub",
            next: "sina.dev",
            error: "HTTP 503".to_string(),
        });
        assert!(
            message.contains("GitHub") && message.contains("sina.dev") && message.contains("503")
        );
        assert_eq!(level, "warning");
        assert_eq!(progress, Some(0));
        let (message, level, progress) = upgrade_download_log(DownloadEvent::Attempt {
            source: "httptunnel.top/gh",
        });
        assert!(message.contains("httptunnel.top/gh"));
        assert_eq!((level, progress), ("info", Some(0)));
        let (_, level, progress) = upgrade_download_log(DownloadEvent::Progress {
            source: "sina.dev",
            downloaded: 50,
            total: Some(100),
        });
        assert_eq!((level, progress), ("progress", Some(50)));
        let (_, _, progress) = upgrade_download_log(DownloadEvent::Progress {
            source: "sina.dev",
            downloaded: 50,
            total: None,
        });
        assert_eq!(progress, None);
    }

    #[tokio::test]
    async fn display_uses_the_running_local_worker_even_without_sharing() {
        use super::worker_display_request;
        use crate::apps::app::{AppType, ManagedApp};
        use axum::{routing::get, Json, Router};
        use serde_json::json;

        let state = shutdown_test_state();
        let apps = super::AppsState::for_test(None, None);
        state.set_apps_state(apps.clone());
        for (id, kind) in [
            ("local", AppType::DesktopApp),
            ("remote", AppType::RemoteApp),
            ("background", AppType::BackgroundApp),
        ] {
            let mut app = ManagedApp::for_test(id, kind);
            app.name = id.into();
            apps.store.add(&app).unwrap();
        }
        for id in ["remote", "background", "unknown"] {
            let response = worker_display_request(&state, id, None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{id}");
        }

        let listener = super::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = Router::new().route(
            "/api/console/display",
            get(|| async { Json(json!({"revision":7})) }).put(
                |headers: super::HeaderMap, Json(body): Json<crate::display::Resize>| async move {
                    assert_eq!(headers["authorization"], "Basic d29ya2VyOnRlc3Q=");
                    assert_eq!(serde_json::to_value(body).unwrap(), json!({
                        "width":1600, "height":1000, "revision":7, "scale":1.25, "fit":"phone-012"
                    }));
                    Json(json!({"revision":8}))
                },
            ),
        );
        let server = tokio::spawn(async move { axum::serve(listener, worker).await.unwrap() });
        assert!(!apps.remote.policy("local").unwrap().enabled);
        let dir = apps.process.runtime_dir("local");
        std::fs::create_dir_all(&dir).unwrap();
        let publish = |supervisor: u32| {
            std::fs::write(
                dir.join("endpoint.json"),
                json!({"port":port,"password":"test","generation":"current","supervisor":supervisor}).to_string(),
            ).unwrap();
        };
        // An endpoint with a live but unrelated supervisor must never be used.
        publish(std::process::id());
        apps.process.testing_insert("local", true);
        let stale = worker_display_request(&state, "local", None).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        publish(apps.process.pid("local").unwrap());
        let resize = crate::display::Resize::Set {
            fit: Some("phone-012".into()),
            width: 1600,
            height: 1000,
            revision: 7,
            scale: Some(1.25),
        };
        for (body, revision) in [(None, 7), (Some(&resize), 8)] {
            let response = worker_display_request(&state, "local", body).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = super::to_bytes(response.into_body(), 1024).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
                json!({"revision": revision})
            );
        }
        server.abort();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn worker_exposes_only_display_and_clipboard_policy_to_its_authenticated_owner() {
        assert!(worker_path_allowed("/api/console/display"));
        assert!(worker_path_allowed("/api/console/clipboard-policy"));
        assert!(worker_path_allowed("/api/downloads"));
        assert!(worker_path_allowed("/api/downloads/file"));
        assert!(is_console_management_path("/api/console/display"));
        for path in [
            "/ai",
            "/ai.html",
            "/ai.js",
            "/api/downloads/",
            "/api/downloads/file/other",
            "/api/downloads%2Ffile",
            "/api/downloads/../apps",
            "/api/agent/images",
            "/api/agent/picture",
            "/api/console/display/",
            "/api/console/clipboard-policy/",
            "/api/console/settings",
            "/api/apps",
            "/api/market",
            "/api/market/install",
            "/api/market/adopt",
            "/api/market/sources",
            "/api/market/sources/preview",
            "/api/market/sources/refresh",
            "/api/market/sources/community",
            "/api/market/update",
            "/api/agent/ws",
            "/api/agent/tasks",
            "/api/agent/tasks/42",
            "/api/agent/conversations",
            "/api/agent/conversations/42",
            "/api/shutdown",
            "/api/restart",
            "/api/upgrade/ws",
            "/api/settings/access",
            "/api/settings/access/current-ip",
            "/api/windows/00000000-0000-4000-8000-000000000001/preview",
            "/terminal/ws",
        ] {
            assert!(!worker_path_allowed(path), "{path}");
        }
    }

    #[test]
    fn access_settings_never_use_the_miao_proxy_or_its_csrf_exception() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::REFERER,
            "http://localhost:8008/proxy/".parse().unwrap(),
        );
        for path in [
            "/api/settings/access",
            "/api/settings/access/current-ip",
            "/api/change-password",
        ] {
            assert!(!super::is_miao_request(path, &headers));
            assert!(!is_console_management_path(path));
        }
        assert!(super::is_miao_request("/api/config", &headers));
    }

    #[test]
    fn console_management_paths_are_restricted() {
        for path in [
            "/console",
            "/console/",
            "/console.html",
            "/console.css",
            "/console.js",
            "/console-X-y_z123.js",
            "/api/console/sessions",
            "/api/console/display",
            "/api/apps",
            "/api/market",
            "/api/market/install",
            "/api/market/adopt",
            "/api/market/sources",
            "/api/market/sources/preview",
            "/api/market/sources/refresh",
            "/api/market/sources/community",
            "/api/market/update",
            "/api/apps/chrome/start",
            "/api/apps/chrome/name",
            "/api/capabilities",
            "/api/capabilities/providers",
            "/api/agent/config",
            "/api/agent/test",
        ] {
            assert!(is_console_management_path(path), "{path}");
        }
    }

    #[test]
    fn non_console_paths_are_not_restricted() {
        for path in [
            "/ai",
            "/ai.html",
            "/ai.js",
            "/api/agent/images",
            "/api/agent/picture",
            "/",
            "/ui-config",
            "/ws-config",
            "/api/console",
            "/api/apps-status",
            "/api/market-status",
            "/api/capabilities-extra",
            "/api/agent",
            "/api/agent/ws",
            "/api/agent/tasks",
            "/api/agent/tasks/42",
            "/api/agent/conversations",
            "/api/agent/conversations/42",
            "/api/shutdown",
            "/terminal/ws",
        ] {
            assert!(!is_console_management_path(path), "{path}");
        }
    }

    #[test]
    fn agent_and_market_state_changes_use_the_same_origin_boundary_as_app_routes() {
        for path in [
            "/api/market/install",
            "/api/market/adopt",
            "/api/market/sources",
            "/api/market/sources/preview",
            "/api/market/sources/refresh",
            "/api/market/sources/community",
            "/api/market/update",
            "/api/agent/images",
            "/api/agent/picture",
            "/api/agent",
            "/api/agent/config",
            "/api/agent/test",
            "/api/agent/tasks",
            "/api/agent/tasks/42",
            "/api/agent/conversations",
            "/api/agent/conversations/42",
        ] {
            assert!(state_change_needs_same_origin(path), "{path}");
        }
        for path in ["/api/agentx", "/api/agent-extra/config", "/ui-config"] {
            assert!(!state_change_needs_same_origin(path), "{path}");
        }
    }

    #[test]
    fn loopback_hosts_are_allowed_for_local_console_access() {
        for host in [
            "localhost",
            "localhost:8008",
            "127.0.0.1",
            "127.0.0.1:8008",
            "::1",
            "[::1]",
            "[::1]:8008",
        ] {
            assert!(host_header_is_loopback(host), "{host}");
        }
    }

    #[test]
    fn non_loopback_hosts_are_rejected_for_local_console_access() {
        for host in [
            "",
            "example.com",
            "example.com:8008",
            "192.168.1.10",
            "192.168.1.10:8008",
            "localhost.example.com",
            "127.0.0.1.example.com",
        ] {
            assert!(!host_header_is_loopback(host), "{host}");
        }
    }
}

/// Cleanup old backup files, keeping only the most recent N backups
async fn cleanup_old_backups(exe_path: &std::path::Path) {
    use std::path::PathBuf;

    let parent_dir = match exe_path.parent() {
        Some(dir) => dir,
        None => return,
    };

    let exe_name = match exe_path.file_name() {
        Some(name) => name.to_string_lossy(),
        None => return,
    };

    // Find all backup files
    let mut backups: Vec<(PathBuf, u64)> = Vec::new();

    if let Ok(mut entries) = tokio::fs::read_dir(parent_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if let Ok(file_name) = entry.file_name().into_string() {
                // Match pattern: {exe_name}.backup-{timestamp}
                if file_name.starts_with(&format!("{}.backup-", exe_name)) {
                    if let Some(timestamp_str) =
                        file_name.strip_prefix(&format!("{}.backup-", exe_name))
                    {
                        if let Ok(timestamp) = timestamp_str.parse::<u64>() {
                            backups.push((entry.path(), timestamp));
                        }
                    }
                }
            }
        }
    }

    // Keep only the 3 most recent backups
    const KEEP_COUNT: usize = 3;
    if backups.len() > KEEP_COUNT {
        // Sort by timestamp (newest first)
        backups.sort_by(|a, b| b.1.cmp(&a.1));

        // Delete old backups
        for (path, _) in backups.iter().skip(KEEP_COUNT) {
            let _ = tokio::fs::remove_file(path).await;
            info!("Cleaned up old backup: {:?}", path);
        }
    }
}
