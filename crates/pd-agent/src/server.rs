use anyhow::Result;
use axum::{
    Json, Router,
    extract::{
        ConnectInfo, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, Request, StatusCode, header},
    middleware::{self, Next},
    response::IntoResponse,
    routing::{get, post},
};
use axum_server::{
    accept::Accept,
    tls_rustls::{RustlsAcceptor, RustlsConfig},
};
use futures_util::StreamExt;
use pd_crypto::{AuditLog, AuthService, Keystore, PairingManager, RateLimiter};
use pd_hal::{HalContext, sys::SystemController};
use pd_protocol::{
    ClipboardMessage, ControlMessage, FsResponse, InputAction, InputEvent, PairRequest,
    PairResponse, RtcSignal, SystemAction, WireFrame,
};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, atomic::Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, RwLock, mpsc};
use tower_http::services::{ServeDir, ServeFile};
use tracing::{info, warn};
use uuid::Uuid;

use crate::{
    files::FileService,
    mux::{MuxSender, spawn_mux_writer},
    pty_mgr::{PtyManager, PtySession},
    rtc::{RtcCmd, RtcSessionHandle, start_webrtc_offer},
};

pub struct AppState {
    pub keystore: RwLock<Keystore>,
    pub pairing: Mutex<PairingManager>,
    pub rate_limiter: Mutex<RateLimiter>,
    pub audit: AuditLog,
    pub hal: HalContext,
    pub sys: SystemController,
    pub pty: PtyManager,
    pub files: FileService,
}

pub async fn build_router(state: Arc<AppState>, client_dist: Option<PathBuf>) -> Router {
    let mut app = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/pair/complete", post(pair_complete_handler))
        .route("/ws", get(ws_handler))
        .with_state(state);

    if let Some(dist_dir) = client_dist {
        if dist_dir.exists() {
            let index = dist_dir.join("index.html");
            app = app
                .fallback_service(ServeDir::new(dist_dir).not_found_service(ServeFile::new(index)))
                .layer(middleware::from_fn(no_cache_shell_headers));
        }
    }
    app
}

async fn no_cache_shell_headers(req: Request<axum::body::Body>, next: Next) -> impl IntoResponse {
    let path = req.uri().path().to_string();
    let mut resp = next.run(req).await;
    if path == "/" || path == "/index.html" || path == "/sw.js" {
        resp.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, no-cache, must-revalidate"),
        );
    }
    resp
}

#[derive(Clone, Debug, Default)]
pub struct NoDelayAcceptor;

impl<S> Accept<tokio::net::TcpStream, S> for NoDelayAcceptor {
    type Stream = tokio::net::TcpStream;
    type Service = S;
    type Future = std::future::Ready<std::io::Result<(tokio::net::TcpStream, S)>>;

    fn accept(&self, stream: tokio::net::TcpStream, service: S) -> Self::Future {
        let _ = stream.set_nodelay(true);
        std::future::ready(Ok((stream, service)))
    }
}

pub fn make_tls_nodelay_acceptor(cfg: RustlsConfig) -> RustlsAcceptor<NoDelayAcceptor> {
    RustlsAcceptor::new(cfg).acceptor(NoDelayAcceptor)
}

pub async fn load_rustls_config(ks: &Keystore) -> Result<RustlsConfig> {
    let (cert_pem, key_pem) = ks.tls_pem_pair();
    let cfg = RustlsConfig::from_pem(cert_pem.as_bytes().to_vec(), key_pem.as_bytes().to_vec())
        .await?;
    Ok(cfg)
}

async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let ks = state.keystore.read().await;
    Json(serde_json::json!({
        "status": "ok",
        "host_id": ks.host_id(),
        "host_name": ks.host_name(),
        "spki_sha256": ks.spki_sha256(),
        "session_type": state.hal.session_type,
        "input_backend": state.hal.input.backend_name(),
        "video_backend": state.hal.capture.encoder_name(),
    }))
}

async fn pair_complete_handler(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<PairRequest>,
) -> impl IntoResponse {
    let ip_key = addr.ip().to_string();
    {
        let mut rl = state.rate_limiter.lock().await;
        if let Err(e) = rl.check(&ip_key) {
            state
                .audit
                .record("pair", &ip_key, None, "rate_limited", e.to_string())
                .await;
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(PairResponse {
                    accepted: false,
                    device_id: None,
                    host_id: None,
                    host_ed25519_pub: None,
                    reason: Some(e.to_string()),
                }),
            );
        }
    }

    let verified = {
        let mut pm = state.pairing.lock().await;
        pm.verify_and_consume(&req)
    };

    match verified {
        Ok((dev_name, pub_b64)) => {
            state.rate_limiter.lock().await.record_success(&ip_key);
            let mut ks = state.keystore.write().await;
            match ks.register_device(dev_name.clone(), pub_b64) {
                Ok(dev) => {
                    let host_id = ks.host_id().to_string();
                    let host_pub = ks.host_ed25519_pub_b64().ok();
                    state
                        .audit
                        .record(
                            "pair",
                            &ip_key,
                            Some(dev.device_id.clone()),
                            "ok",
                            format!("paired device {dev_name}"),
                        )
                        .await;
                    (
                        StatusCode::OK,
                        Json(PairResponse {
                            accepted: true,
                            device_id: Some(dev.device_id),
                            host_id: Some(host_id),
                            host_ed25519_pub: host_pub,
                            reason: None,
                        }),
                    )
                }
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(PairResponse {
                        accepted: false,
                        device_id: None,
                        host_id: None,
                        host_ed25519_pub: None,
                        reason: Some(e.to_string()),
                    }),
                ),
            }
        }
        Err(e) => {
            let lock_secs = state.rate_limiter.lock().await.record_failure(&ip_key);
            let detail = match lock_secs {
                Some(s) => format!("{e} (locked out for {s}s)"),
                None => e.to_string(),
            };
            state
                .audit
                .record("pair", &ip_key, None, "rejected", &detail)
                .await;
            (
                StatusCode::UNAUTHORIZED,
                Json(PairResponse {
                    accepted: false,
                    device_id: None,
                    host_id: None,
                    host_ed25519_pub: None,
                    reason: Some(detail),
                }),
            )
        }
    }
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws_session(socket, addr, state))
}

async fn handle_ws_session(socket: WebSocket, addr: SocketAddr, state: Arc<AppState>) {
    let ip_key = addr.ip().to_string();
    {
        let mut rl = state.rate_limiter.lock().await;
        if let Err(e) = rl.check(&ip_key) {
            state
                .audit
                .record("auth", &ip_key, None, "rate_limited", e.to_string())
                .await;
            return;
        }
    }

    let (ws_sink, mut ws_stream) = socket.split();
    let (mux, writer_handle) = spawn_mux_writer(ws_sink);

    // 1. Send mutual Ed25519 AuthChallenge
    let challenge = {
        let ks = state.keystore.read().await;
        match AuthService::issue_challenge(&ks) {
            Ok(c) => c,
            Err(e) => {
                warn!(error = %e, "failed to issue challenge");
                return;
            }
        }
    };

    if let Ok(bytes) = WireFrame::ControlJson(ControlMessage::AuthChallenge {
        host_id: challenge.host_id.clone(),
        host_name: challenge.host_name.clone(),
        host_ed25519_pub: challenge.host_ed25519_pub.clone(),
        nonce_b64: challenge.nonce_b64.clone(),
        timestamp_ms: challenge.timestamp_ms,
        spki_sha256: challenge.spki_sha256.clone(),
        host_sig: challenge.host_sig.clone(),
    })
    .encode()
    {
        let _ = mux.p1_interactive.send(bytes).await;
    }

    // 2. Wait for AuthResponse within 10s
    let auth_device_id = match tokio::time::timeout(Duration::from_secs(10), ws_stream.next()).await
    {
        Ok(Some(Ok(Message::Binary(raw)))) => match WireFrame::decode(&raw) {
            Ok(WireFrame::ControlJson(ControlMessage::AuthResponse {
                device_id,
                client_ed25519_pub,
                client_sig,
            })) => {
                let verify_res = {
                    let ks = state.keystore.read().await;
                    AuthService::verify_response(
                        &ks,
                        &challenge,
                        &device_id,
                        &client_ed25519_pub,
                        &client_sig,
                    )
                };
                match verify_res {
                    Ok(()) => {
                        state.rate_limiter.lock().await.record_success(&ip_key);
                        let _ = state.keystore.write().await.touch_device(&device_id);
                        state
                            .audit
                            .record(
                                "auth",
                                &ip_key,
                                Some(device_id.clone()),
                                "ok",
                                "authenticated via mutual Ed25519 challenge",
                            )
                            .await;
                        device_id
                    }
                    Err(e) => {
                        let lock = state.rate_limiter.lock().await.record_failure(&ip_key);
                        state
                            .audit
                            .record("auth", &ip_key, Some(device_id), "rejected", e.to_string())
                            .await;
                        if let Ok(rej) = WireFrame::ControlJson(ControlMessage::AuthReject {
                            reason: e.to_string(),
                            retry_after_secs: lock,
                        })
                        .encode()
                        {
                            let _ = mux.p1_interactive.send(rej).await;
                        }
                        drop(mux);
                        let _ = writer_handle.await;
                        return;
                    }
                }
            }
            _ => {
                let _ = state.rate_limiter.lock().await.record_failure(&ip_key);
                state
                    .audit
                    .record("auth", &ip_key, None, "rejected", "invalid handshake frame")
                    .await;
                return;
            }
        },
        _ => return,
    };

    // 3. Send AuthAck with HAL capabilities
    let session_uuid = Uuid::new_v4();
    let (w, h) = state.hal.capture.resolution();
    let host_id = state.keystore.read().await.host_id().to_string();
    if let Ok(ack) = WireFrame::ControlJson(ControlMessage::AuthAck {
        session_id: session_uuid,
        host_id,
        session_type: state.hal.session_type.clone(),
        input_backend: state.hal.input.backend_name().to_string(),
        video_backend: state.hal.capture.encoder_name().to_string(),
        screen_width: w,
        screen_height: h,
    })
    .encode()
    {
        let _ = mux.p1_interactive.send(ack).await;
    }
    let _ = state.hal.capture.force_keyframe();

    info!(%addr, device_id = %auth_device_id, "authenticated remote cockpit session");

    // Channels for WebRTC DataChannel ingress into this session
    let (dc_ctrl_tx, mut dc_ctrl_rx) = mpsc::channel::<Vec<u8>>(128);
    let (dc_file_tx, mut dc_file_rx) = mpsc::channel::<Vec<u8>>(32);

    // Track active PTY subscriptions for this WS connection
    let (pty_fwd_tx, mut pty_fwd_rx) = mpsc::channel::<(Uuid, u64, bytes::Bytes)>(256);

    // Auto-enable WakeLock while remote session is active (best effort)
    let _ = state.sys.set_wakelock(true).await;

    // Spawn 1 Hz Telemetry & Clipboard watcher task
    let state_tel = Arc::clone(&state);
    let mux_tel = mux.clone();
    let tel_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        loop {
            interval.tick().await;
            let snap = state_tel
                .sys
                .telemetry(
                    &state_tel.hal.session_type,
                    state_tel.hal.capture.encoder_name(),
                )
                .await;
            if let Ok(encoded) = WireFrame::ControlJson(ControlMessage::Telemetry(snap)).encode() {
                if mux_tel.p2_control.try_send(encoded).is_err() && mux_tel.p2_control.is_closed() {
                    break;
                }
            }
            if let Some((text, seq)) = state_tel.sys.poll_clipboard_change().await {
                if let Ok(encoded) = WireFrame::ControlJson(ControlMessage::Clipboard(
                    ClipboardMessage::HostClipboardChanged { text, seq },
                ))
                .encode()
                {
                    let _ = mux_tel.p2_control.try_send(encoded);
                }
            }
        }
    });

    let mut rtc_handle: Option<RtcSessionHandle> = None;
    let mut video_rx = state.hal.capture.subscribe_frames();
    let mut attached_pty_tasks = Vec::new();

    loop {
        tokio::select! {
            biased;
            // Incoming WebSocket frame
            ws_item = ws_stream.next() => {
                let Some(Ok(msg)) = ws_item else { break };
                match msg {
                    Message::Binary(raw) => {
                        match WireFrame::decode(&raw) {
                            Ok(WireFrame::Input(ev)) => {
                                handle_p0_input(&state, &mux, ev);
                            }
                            Ok(WireFrame::PtyData { session_id, data, .. }) => {
                                let _ = state.pty.write_to(session_id, &data).await;
                            }
                            Ok(WireFrame::ControlJson(ctrl)) => {
                                handle_control_msg(
                                    &state,
                                    &mux,
                                    &ip_key,
                                    &auth_device_id,
                                    ctrl,
                                    &mut rtc_handle,
                                    &dc_ctrl_tx,
                                    &dc_file_tx,
                                    &pty_fwd_tx,
                                    &mut attached_pty_tasks,
                                ).await;
                            }
                            Ok(WireFrame::FileChunk {
                                transfer_id,
                                offset,
                                is_eof,
                                is_upload,
                                sha256,
                                payload,
                                ..
                            }) if is_upload => {
                                if let Some(done) = state
                                    .files
                                    .handle_upload_chunk(transfer_id, offset, is_eof, sha256, &payload)
                                    .await
                                {
                                    if let Ok(enc) = WireFrame::ControlJson(ControlMessage::FsRes(done)).encode() {
                                        let _ = mux.p2_control.send(enc).await;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            // Forward PTY output on P1 Interactive channel
            Some((sid, seq, data)) = pty_fwd_rx.recv() => {
                if let Ok(enc) = (WireFrame::PtyData { session_id: sid, seq, data }).encode() {
                    let _ = mux.p1_interactive.try_send(enc);
                }
            }
            // Forward video fallback frames whenever WebRTC DTLS-SRTP isn't connected yet
            Ok(vframe) = video_rx.recv() => {
                let rtc_ready = rtc_handle
                    .as_ref()
                    .is_some_and(|h| h.rtc_connected.load(Ordering::Relaxed));
                if !rtc_ready {
                    if let Ok(enc) = (WireFrame::VideoFrame {
                        seq: vframe.seq,
                        is_keyframe: vframe.is_keyframe,
                        pts_ms: vframe.pts_ms,
                        payload: vframe.annexb_nals,
                    }).encode() {
                        let _ = mux.p2_control.try_send(enc);
                    }
                }
            }
            // WebRTC DataChannel pd-control ingress
            Some(dc_bytes) = dc_ctrl_rx.recv() => {
                // Reconstruct with CHANNEL_CONTROL prefix for unified decoder
                let mut prefixed = Vec::with_capacity(1 + dc_bytes.len());
                prefixed.push(pd_protocol::CHANNEL_CONTROL);
                prefixed.extend_from_slice(&dc_bytes);
                match WireFrame::decode(&prefixed) {
                    Ok(WireFrame::PtyData { session_id, data, .. }) => {
                        let _ = state.pty.write_to(session_id, &data).await;
                    }
                    Ok(WireFrame::ControlJson(ctrl)) => {
                        handle_control_msg(
                            &state,
                            &mux,
                            &ip_key,
                            &auth_device_id,
                            ctrl,
                            &mut rtc_handle,
                            &dc_ctrl_tx,
                            &dc_file_tx,
                            &pty_fwd_tx,
                            &mut attached_pty_tasks,
                        ).await;
                    }
                    _ => {}
                }
            }
            // WebRTC DataChannel pd-files ingress
            Some(dc_file_bytes) = dc_file_rx.recv() => {
                let mut prefixed = Vec::with_capacity(1 + dc_file_bytes.len());
                prefixed.push(pd_protocol::CHANNEL_FILE);
                prefixed.extend_from_slice(&dc_file_bytes);
                if let Ok(WireFrame::FileChunk {
                    transfer_id,
                    offset,
                    is_eof,
                    is_upload,
                    sha256,
                    payload,
                    ..
                }) = WireFrame::decode(&prefixed) {
                    if is_upload {
                        if let Some(done) = state
                            .files
                            .handle_upload_chunk(transfer_id, offset, is_eof, sha256, &payload)
                            .await
                        {
                            if let Ok(enc) = WireFrame::ControlJson(ControlMessage::FsRes(done)).encode() {
                                let _ = mux.p2_control.send(enc).await;
                            }
                        }
                    }
                }
            }
        }
    }

    tel_task.abort();
    for t in attached_pty_tasks {
        t.abort();
    }
    if let Some(h) = rtc_handle {
        let _ = h.cmd_tx.send(RtcCmd::Close);
    }
    // Note: PTY processes stay alive in PtyManager across disconnect so Wi-Fi <-> 5G handovers preserve vim/htop!
    info!(%addr, device_id = %auth_device_id, "session closed (PTYs preserved for handover)");
}

fn handle_p0_input(state: &AppState, mux: &MuxSender, ev: InputEvent) {
    match ev.action {
        InputAction::Ping { seq, client_ts_us } => {
            let host_us = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_micros() as u64);
            if let Ok(pong) = WireFrame::Input(InputEvent {
                seq,
                action: InputAction::Pong {
                    seq,
                    client_ts_us,
                    host_dispatch_us: host_us,
                },
            })
            .encode()
            {
                let _ = mux.p0_input.send(pong);
            }
        }
        other => {
            let _ = state.hal.input.dispatch(&other);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_control_msg(
    state: &Arc<AppState>,
    mux: &MuxSender,
    ip_key: &str,
    device_id: &str,
    ctrl: ControlMessage,
    rtc_handle: &mut Option<RtcSessionHandle>,
    dc_ctrl_tx: &mpsc::Sender<Vec<u8>>,
    dc_file_tx: &mpsc::Sender<Vec<u8>>,
    pty_fwd_tx: &mpsc::Sender<(Uuid, u64, bytes::Bytes)>,
    attached_pty_tasks: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    match ctrl {
        ControlMessage::Heartbeat { ts_ms } => {
            if let Ok(enc) = WireFrame::ControlJson(ControlMessage::HeartbeatAck { ts_ms }).encode() {
                let _ = mux.p1_interactive.try_send(enc);
            }
        }
        ControlMessage::Rtc(sig) => match sig {
            RtcSignal::RequestOffer { .. } => {
                if let Some(old) = rtc_handle.take() {
                    let _ = old.cmd_tx.send(RtcCmd::Close);
                }
                match start_webrtc_offer(
                    Arc::clone(&state.hal.input),
                    Arc::clone(&state.hal.capture),
                    dc_ctrl_tx.clone(),
                    dc_file_tx.clone(),
                )
                .await
                {
                    Ok((sdp, handle)) => {
                        *rtc_handle = Some(handle);
                        let _ = state.hal.capture.force_keyframe();
                        if let Ok(enc) =
                            WireFrame::ControlJson(ControlMessage::Rtc(RtcSignal::Offer { sdp }))
                                .encode()
                        {
                            let _ = mux.p1_interactive.send(enc).await;
                        }
                    }
                    Err(e) => warn!(error = %e, "WebRTC offer failed; continuing over TLS-Mux"),
                }
            }
            RtcSignal::Answer { sdp } => {
                if let Some(h) = rtc_handle {
                    let _ = h.cmd_tx.send(RtcCmd::AcceptAnswer(sdp));
                }
            }
            RtcSignal::IceCandidate { candidate, .. } => {
                if let Some(h) = rtc_handle {
                    let _ = h.cmd_tx.send(RtcCmd::AddRemoteIce(candidate));
                }
            }
            RtcSignal::SetBitrate { bitrate_kbps } => {
                let _ = state.hal.capture.set_bitrate_kbps(bitrate_kbps.clamp(300, 12000));
            }
            RtcSignal::Offer { .. } => {}
        },
        ControlMessage::PtyReq(req) => {
            let (res, maybe_sess) = state.pty.handle_request(req).await;
            if let Some(sess) = maybe_sess {
                spawn_pty_forwarder(sess, pty_fwd_tx.clone(), attached_pty_tasks);
            }
            if let Ok(enc) = WireFrame::ControlJson(ControlMessage::PtyRes(res)).encode() {
                let _ = mux.p1_interactive.send(enc).await;
            }
        }
        ControlMessage::FsReq(req) => {
            let audit_detail = format!("{req:?}");
            let res = state
                .files
                .handle_request(req, mux.p3_bulk.clone(), mux.p2_control.clone())
                .await;
            let ok = !matches!(res, FsResponse::Error { .. });
            if audit_detail.contains("Delete") || audit_detail.contains("StartUpload") {
                state
                    .audit
                    .record(
                        "filesystem",
                        ip_key,
                        Some(device_id.to_string()),
                        if ok { "ok" } else { "error" },
                        audit_detail,
                    )
                    .await;
            }
            if let Ok(enc) = WireFrame::ControlJson(ControlMessage::FsRes(res)).encode() {
                let _ = mux.p2_control.send(enc).await;
            }
        }
        ControlMessage::Sys(action) => match action {
            SystemAction::GetTelemetry => {
                let snap = state
                    .sys
                    .telemetry(&state.hal.session_type, state.hal.capture.encoder_name())
                    .await;
                if let Ok(enc) = WireFrame::ControlJson(ControlMessage::Telemetry(snap)).encode() {
                    let _ = mux.p2_control.send(enc).await;
                }
            }
            SystemAction::GetAuditLog { limit } => {
                let events = state.audit.tail(limit).await;
                if let Ok(enc) = WireFrame::ControlJson(ControlMessage::SysResult {
                    ok: true,
                    message: "audit tail".into(),
                    audit_events: Some(events),
                })
                .encode()
                {
                    let _ = mux.p2_control.send(enc).await;
                }
            }
            SystemAction::StopAgent { confirm } => {
                if !confirm {
                    if let Ok(enc) = WireFrame::ControlJson(ControlMessage::SysResult {
                        ok: false,
                        message: "stop agent requires confirm=true".into(),
                        audit_events: None,
                    })
                    .encode()
                    {
                        let _ = mux.p2_control.send(enc).await;
                    }
                    return;
                }
                state
                    .audit
                    .record(
                        "system",
                        ip_key,
                        Some(device_id.to_string()),
                        "ok",
                        "StopAgent: shutting down PocketDesk agent, capture, and tunnel",
                    )
                    .await;
                if let Ok(enc) = WireFrame::ControlJson(ControlMessage::SysResult {
                    ok: true,
                    message: "PocketDesk agent stopping...".into(),
                    audit_events: None,
                })
                .encode()
                {
                    let _ = mux.p2_control.send(enc).await;
                }
                tokio::spawn(async {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    #[cfg(target_os = "linux")]
                    {
                        let _ = tokio::process::Command::new("systemctl")
                            .args(["--user", "stop", "pocketdesk-agent"])
                            .status()
                            .await;
                    }
                    std::process::exit(0);
                });
            }
            other => {
                let action_label = match &other {
                    SystemAction::UnlockInject { .. } => "UnlockInject(***)".to_string(),
                    _ => format!("{other:?}"),
                };
                let res = state.sys.execute_action(&other, &state.hal.input).await;
                let (ok, message) = match res {
                    Ok(msg) => (true, msg),
                    Err(e) => (false, e.to_string()),
                };
                state
                    .audit
                    .record(
                        "system",
                        ip_key,
                        Some(device_id.to_string()),
                        if ok { "ok" } else { "error" },
                        format!("{action_label}: {message}"),
                    )
                    .await;
                if let Ok(enc) = WireFrame::ControlJson(ControlMessage::SysResult {
                    ok,
                    message,
                    audit_events: None,
                })
                .encode()
                {
                    let _ = mux.p2_control.send(enc).await;
                }
            }
        },
        ControlMessage::Clipboard(ClipboardMessage::SetHostClipboard { text }) => {
            let _ = state.sys.set_clipboard(&text).await;
        }
        _ => {}
    }
}

fn spawn_pty_forwarder(
    sess: Arc<PtySession>,
    fwd_tx: mpsc::Sender<(Uuid, u64, bytes::Bytes)>,
    handles: &mut Vec<tokio::task::JoinHandle<()>>,
) {
    let mut rx = sess.subscribe();
    let sid = sess.id;
    let h = tokio::spawn(async move {
        while let Ok((seq, chunk)) = rx.recv().await {
            if fwd_tx.send((sid, seq, chunk)).await.is_err() {
                break;
            }
        }
    });
    handles.push(h);
}
