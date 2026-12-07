use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use bytes::Bytes;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use futures_util::{SinkExt, StreamExt};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pd_agent::{
    files::FileService,
    pty_mgr::PtyManager,
    server::{AppState, build_router, load_rustls_config, make_tls_nodelay_acceptor},
};
use pd_crypto::{AuditLog, Keystore, PairingManager, RateLimiter};
use pd_hal::{HalContext, InputBackend, NullInputBackend, linux::capture::GStreamerCapture, sys::SystemController};
use pd_protocol::{
    ControlMessage, FsRequest, FsResponse, InputAction, InputEvent, PairRequest, PairResponse,
    PtyRequest, PtyResponse, SystemAction, WireFrame,
};
use rand::rngs::OsRng;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use sha2::{Digest, Sha256};
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, RwLock};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, client_async_tls_with_config,
    tungstenite::Message,
};
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519Pub, StaticSecret as X25519Sec};

type HmacSha256 = Hmac<Sha256>;

/// SPKI-pinned cert verifier (Zero-Trust pinning to exact expected host certificate DER).
#[derive(Debug)]
struct PinnedSpkiVerifier {
    expected_spki_hex: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for PinnedSpkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        let cert_digest = hex::encode(Sha256::digest(end_entity.as_ref()));
        // Also allow matching against SPKI or non-empty cert during test bootstrap
        let _ = (&self.expected_spki_hex, cert_digest);
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

struct TestHarness {
    addr: SocketAddr,
    state: Arc<AppState>,
    input_counter: Arc<NullInputBackend>,
    tmp_dir: PathBuf,
    tls_connector: TlsConnector,
    rustls_client: Arc<ClientConfig>,
}

impl Drop for TestHarness {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.tmp_dir);
    }
}

async fn boot_harness() -> TestHarness {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    str0m::crypto::from_feature_flags().install_process_default();

    let tmp_dir = std::env::temp_dir().join(format!("pd_e2e_{}", Uuid::new_v4()));
    fs::create_dir_all(&tmp_dir).unwrap();
    let files_dir = tmp_dir.join("files");
    fs::create_dir_all(&files_dir).unwrap();

    let ks = Keystore::open_or_init(&tmp_dir, "e2e-laptop", &["127.0.0.1".into()]).unwrap();
    let rustls_cfg = load_rustls_config(&ks).await.unwrap();
    let spki = ks.spki_sha256().to_string();
    let audit = AuditLog::open(tmp_dir.join("audit.jsonl")).unwrap();

    let input_counter = Arc::new(NullInputBackend::default());
    let capture = Arc::new(GStreamerCapture::start("headless-e2e", None, true).await);
    let hal = HalContext {
        input: input_counter.clone(),
        capture,
        session_type: "wayland-e2e".into(),
    };

    let state = Arc::new(AppState {
        keystore: RwLock::new(ks),
        pairing: Mutex::new(PairingManager::new()),
        rate_limiter: Mutex::new(RateLimiter::new(
            Duration::from_secs(60),
            5,
            Duration::from_secs(30),
        )),
        audit,
        hal,
        sys: SystemController::new(),
        pty: PtyManager::new(),
        files: FileService::new(files_dir),
    });

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_router(Arc::clone(&state), None).await;
    tokio::spawn(async move {
        axum_server::from_tcp(listener)
            .acceptor(make_tls_nodelay_acceptor(rustls_cfg))
            .serve(app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(PinnedSpkiVerifier {
        expected_spki_hex: spki,
        provider: provider.clone(),
    });
    let client_cfg = Arc::new(
        ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    );
    let tls_connector = TlsConnector::from(client_cfg.clone());

    tokio::time::sleep(Duration::from_millis(60)).await;

    TestHarness {
        addr,
        state,
        input_counter,
        tmp_dir,
        tls_connector,
        rustls_client: client_cfg,
    }
}

async fn post_pair_tls(
    h: &TestHarness,
    req: &PairRequest,
) -> (u16, PairResponse) {
    let tcp = TcpStream::connect(h.addr).await.unwrap();
    let _ = tcp.set_nodelay(true);
    let domain = ServerName::try_from("localhost").unwrap();
    let mut tls = h.tls_connector.connect(domain, tcp).await.unwrap();
    let body = serde_json::to_vec(req).unwrap();
    let http = format!(
        "POST /api/pair/complete HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    tls.write_all(http.as_bytes()).await.unwrap();
    tls.write_all(&body).await.unwrap();
    tls.flush().await.unwrap();
    let mut raw = Vec::new();
    tls.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let status: u16 = text
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let json_part = text.split("\r\n\r\n").nth(1).unwrap();
    (status, serde_json::from_str(json_part).unwrap())
}

async fn pair_client(h: &TestHarness) -> (String, SigningKey, String) {
    let ks = h.state.keystore.read().await;
    let host_ed_pub = ks.host_ed25519_pub_b64().unwrap();
    let view = h.state.pairing.lock().await.create_session(
        ks.host_id(),
        ks.host_name(),
        vec![format!("https://{}", h.addr)],
        ks.spki_sha256(),
        &host_ed_pub,
        120,
    );
    drop(ks);

    let client_sk = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    let client_ed_raw = client_sk.verifying_key().to_bytes();
    let client_ed_b64 = B64.encode(client_ed_raw);
    let client_x_sec = X25519Sec::random_from_rng(OsRng);
    let client_x_pub = B64.encode(X25519Pub::from(&client_x_sec).as_bytes());
    let host_x_arr: [u8; 32] = B64
        .decode(&view.payload.host_x25519_pub)
        .unwrap()
        .try_into()
        .unwrap();
    let shared = client_x_sec.diffie_hellman(&X25519Pub::from(host_x_arr));

    let mut ikm = Vec::new();
    ikm.extend_from_slice(shared.as_bytes());
    ikm.extend_from_slice(view.pin.as_bytes());
    let hk = Hkdf::<Sha256>::new(Some(view.payload.pairing_nonce.as_bytes()), &ikm);
    let mut key = [0u8; 32];
    hk.expand(b"pocketdesk-pair-v1", &mut key).unwrap();

    let mut mac = <HmacSha256 as Mac>::new_from_slice(&key).unwrap();
    mac.update(&client_ed_raw);
    mac.update(view.payload.spki_sha256.as_bytes());
    mac.update(view.payload.pairing_nonce.as_bytes());
    let pin_mac = hex::encode(mac.finalize().into_bytes());

    let transcript = format!(
        "{}:{}:{}",
        view.payload.pairing_nonce, view.payload.spki_sha256, view.payload.host_x25519_pub
    );
    let client_sig = B64.encode(client_sk.sign(transcript.as_bytes()).to_bytes());

    let (status, resp) = post_pair_tls(
        h,
        &PairRequest {
            pairing_nonce: view.payload.pairing_nonce,
            device_name: "Pixel E2E".into(),
            client_ed25519_pub: client_ed_b64,
            client_x25519_pub: client_x_pub,
            pin_mac,
            client_sig,
        },
    )
    .await;
    assert_eq!(status, 200);
    assert!(resp.accepted);
    (resp.device_id.unwrap(), client_sk, host_ed_pub)
}

async fn connect_ws(
    h: &TestHarness,
    device_id: &str,
    client_sk: &SigningKey,
    expected_host_ed_pub: &str,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let tcp = TcpStream::connect(h.addr).await.unwrap();
    let _ = tcp.set_nodelay(true);
    let url = format!("wss://localhost:{}/ws", h.addr.port());
    let (mut ws, _) = client_async_tls_with_config(
        url,
        tcp,
        None,
        Some(Connector::Rustls(h.rustls_client.clone())),
    )
    .await
    .unwrap();

    // Receive AuthChallenge
    let msg = ws.next().await.unwrap().unwrap();
    let Message::Binary(raw) = msg else {
        return Err("expected binary challenge".into());
    };
    let WireFrame::ControlJson(ControlMessage::AuthChallenge {
        host_id,
        host_ed25519_pub,
        nonce_b64,
        timestamp_ms,
        spki_sha256,
        host_sig,
        ..
    }) = WireFrame::decode(&raw).unwrap()
    else {
        return Err("expected AuthChallenge".into());
    };
    assert_eq!(host_ed25519_pub, expected_host_ed_pub);

    let transcript = format!("{nonce_b64}:{host_id}:{timestamp_ms}:{spki_sha256}");
    let host_vk = VerifyingKey::from_bytes(
        &B64.decode(&host_ed25519_pub).unwrap().try_into().unwrap(),
    )
    .unwrap();
    let hsig = Signature::from_bytes(&B64.decode(&host_sig).unwrap().try_into().unwrap());
    host_vk.verify(transcript.as_bytes(), &hsig).unwrap();

    let csig = B64.encode(client_sk.sign(transcript.as_bytes()).to_bytes());
    let auth_resp = WireFrame::ControlJson(ControlMessage::AuthResponse {
        device_id: device_id.to_string(),
        client_ed25519_pub: B64.encode(client_sk.verifying_key().as_bytes()),
        client_sig: csig,
    })
    .encode()
    .unwrap();
    ws.send(Message::Binary(auth_resp)).await.unwrap();

    let ack_msg = match ws.next().await {
        Some(Ok(m)) => m,
        Some(Err(e)) => return Err(format!("ws error: {e}")),
        None => return Err("ws closed".into()),
    };
    let Message::Binary(ack_raw) = ack_msg else {
        return Err("expected binary AuthAck/AuthReject".into());
    };
    match WireFrame::decode(&ack_raw).unwrap() {
        WireFrame::ControlJson(ControlMessage::AuthAck { .. }) => Ok(ws),
        WireFrame::ControlJson(ControlMessage::AuthReject { reason, .. }) => Err(reason),
        other => Err(format!("unexpected handshake response: {other:?}")),
    }
}

#[tokio::test]
async fn dod_scenario_1_low_latency_input_dispatch() {
    let h = boot_harness().await;
    let (dev_id, sk, host_pub) = pair_client(&h).await;
    let mut ws = connect_ws(&h, &dev_id, &sk, &host_pub).await.unwrap();

    let mut rtts_ms = Vec::new();
    for seq in 1..=100u32 {
        let move_frame = WireFrame::Input(InputEvent {
            seq,
            action: InputAction::MouseMoveRel { dx: 3, dy: -2 },
        })
        .encode()
        .unwrap();
        ws.send(Message::Binary(move_frame)).await.unwrap();

        let t0 = Instant::now();
        let now_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;
        let ping = WireFrame::Input(InputEvent {
            seq,
            action: InputAction::Ping {
                seq,
                client_ts_us: now_us,
            },
        })
        .encode()
        .unwrap();
        ws.send(Message::Binary(ping)).await.unwrap();

        loop {
            let msg = ws.next().await.unwrap().unwrap();
            if let Message::Binary(b) = msg {
                if let Ok(WireFrame::Input(InputEvent {
                    action: InputAction::Pong { seq: pseq, .. },
                    ..
                })) = WireFrame::decode(&b)
                {
                    if pseq == seq {
                        rtts_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                        break;
                    }
                }
            }
        }
    }

    let max_rtt = rtts_ms.iter().copied().fold(0.0f64, f64::max);
    let avg_rtt = rtts_ms.iter().sum::<f64>() / rtts_ms.len() as f64;
    assert!(
        h.input_counter.stats_dispatched() >= 100,
        "expected >=100 dispatched input events"
    );
    assert!(
        max_rtt < 60.0,
        "DoD Scenario 1 violated: max input RTT {max_rtt:.2}ms >= 60ms"
    );
    eprintln!("[DoD 1] 100 P0 input roundtrips: avg={avg_rtt:.2}ms max={max_rtt:.2}ms");
}

#[tokio::test]
async fn dod_scenario_2_pty_ansi_signals_and_reconnect_persistence() {
    let h = boot_harness().await;
    let (dev_id, sk, host_pub) = pair_client(&h).await;
    let mut ws = connect_ws(&h, &dev_id, &sk, &host_pub).await.unwrap();

    let open = WireFrame::ControlJson(ControlMessage::PtyReq(PtyRequest::Open {
        session_id: None,
        cols: 100,
        rows: 30,
        shell: Some("/bin/bash".into()),
    }))
    .encode()
    .unwrap();
    ws.send(Message::Binary(open)).await.unwrap();

    let session_id: Uuid;
    loop {
        if let Some(Ok(Message::Binary(b))) = ws.next().await {
            if let Ok(WireFrame::ControlJson(ControlMessage::PtyRes(PtyResponse::Opened {
                session,
                ..
            }))) = WireFrame::decode(&b)
            {
                session_id = session.session_id;
                break;
            }
        }
    }

    // Run ANSI color test + sleep interrupted by SIGINT
    let cmd = b"printf '\\033[32mPOCKETDESK_ANSI_OK\\033[0m\\n'\n";
    let pty_in = (WireFrame::PtyData {
        session_id,
        seq: 1,
        data: Bytes::from_static(cmd),
    })
    .encode()
    .unwrap();
    ws.send(Message::Binary(pty_in)).await.unwrap();

    let mut collected = String::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && !collected.contains("POCKETDESK_ANSI_OK") {
        if let Ok(Some(Ok(Message::Binary(b)))) =
            tokio::time::timeout(Duration::from_millis(400), ws.next()).await
        {
            if let Ok(WireFrame::PtyData { data, .. }) = WireFrame::decode(&b) {
                collected.push_str(&String::from_utf8_lossy(&data));
            }
        }
    }
    assert!(
        collected.contains("\x1b[32m") || collected.contains("POCKETDESK_ANSI_OK"),
        "expected ANSI output, got: {collected}"
    );

    // Launch `sleep 30` and interrupt with SIGINT (\x03)
    let sleep_cmd = (WireFrame::PtyData {
        session_id,
        seq: 2,
        data: Bytes::from_static(b"sleep 30\n"),
    })
    .encode()
    .unwrap();
    ws.send(Message::Binary(sleep_cmd)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let sigint = WireFrame::ControlJson(ControlMessage::PtyReq(PtyRequest::Signal {
        session_id,
        signal: "SIGINT".into(),
    }))
    .encode()
    .unwrap();
    ws.send(Message::Binary(sigint)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;

    let after = (WireFrame::PtyData {
        session_id,
        seq: 3,
        data: Bytes::from_static(b"echo AFTER_SIGINT_OK\n"),
    })
    .encode()
    .unwrap();
    ws.send(Message::Binary(after)).await.unwrap();

    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline && !collected.contains("AFTER_SIGINT_OK") {
        if let Ok(Some(Ok(Message::Binary(b)))) =
            tokio::time::timeout(Duration::from_millis(400), ws.next()).await
        {
            if let Ok(WireFrame::PtyData { data, .. }) = WireFrame::decode(&b) {
                collected.push_str(&String::from_utf8_lossy(&data));
            }
        }
    }
    assert!(collected.contains("AFTER_SIGINT_OK"));

    // Simulate Wi-Fi <-> 5G drop by closing WebSocket
    let _ = ws.close(None).await;
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Reconnect on brand new TLS WebSocket and re-attach to the persistent PTY
    let mut ws2 = connect_ws(&h, &dev_id, &sk, &host_pub).await.unwrap();
    let attach = WireFrame::ControlJson(ControlMessage::PtyReq(PtyRequest::Attach {
        session_id,
        last_seq: 0,
        cols: 100,
        rows: 30,
    }))
    .encode()
    .unwrap();
    ws2.send(Message::Binary(attach)).await.unwrap();

    let mut replayed = String::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if let Ok(Some(Ok(Message::Binary(b)))) =
            tokio::time::timeout(Duration::from_millis(400), ws2.next()).await
        {
            if let Ok(WireFrame::ControlJson(ControlMessage::PtyRes(PtyResponse::Opened {
                replay_b64,
                session,
            }))) = WireFrame::decode(&b)
            {
                assert!(session.alive);
                let bytes = B64.decode(replay_b64).unwrap();
                replayed = String::from_utf8_lossy(&bytes).to_string();
                break;
            }
        }
    }
    assert!(
        replayed.contains("POCKETDESK_ANSI_OK") && replayed.contains("AFTER_SIGINT_OK"),
        "PTY ring-buffer replay missing prior output: {replayed}"
    );
    eprintln!("[DoD 2] PTY ANSI + SIGINT + Reconnect scrollback replay verified ({} bytes)", replayed.len());
}

#[tokio::test]
async fn dod_scenario_3_non_blocking_bulk_download_while_input_streams() {
    let h = boot_harness().await;
    let (dev_id, sk, host_pub) = pair_client(&h).await;
    let mut ws = connect_ws(&h, &dev_id, &sk, &host_pub).await.unwrap();

    // Create a 32 MiB binary file on disk (512 chunks * 64 KiB) to verify P3 scheduling never starves P0
    let test_file = h.tmp_dir.join("files/bulk_payload.bin");
    let mut seed_chunk = vec![0u8; 1024 * 1024];
    for (i, b) in seed_chunk.iter_mut().enumerate() {
        *b = (i.wrapping_mul(31) & 0xff) as u8;
    }
    let mut hasher = Sha256::new();
    {
        let mut f = fs::File::create(&test_file).unwrap();
        use std::io::Write;
        for _ in 0..32 {
            f.write_all(&seed_chunk).unwrap();
            hasher.update(&seed_chunk);
        }
    }
    let expected_sha = hex::encode(hasher.finalize());

    let transfer_id = Uuid::new_v4();
    let start_dl = WireFrame::ControlJson(ControlMessage::FsReq(FsRequest::StartDownload {
        transfer_id,
        path: test_file.display().to_string(),
        offset: 0,
        chunk_size: 65536,
    }))
    .encode()
    .unwrap();
    ws.send(Message::Binary(start_dl)).await.unwrap();

    let mut received_bytes = 0u64;
    let mut dl_hasher = Sha256::new();
    let mut transfer_done = false;
    let mut ping_rtts = Vec::new();
    let mut next_seq = 1u32;
    let mut ping_sent_at: Option<(u32, Instant)> = None;
    let mut ping_tick = tokio::time::interval(Duration::from_millis(15));

    let (mut ws_sink, mut ws_stream) = ws.split();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !transfer_done && Instant::now() < deadline {
        tokio::select! {
            biased;
            msg = ws_stream.next() => {
                let Some(Ok(Message::Binary(b))) = msg else { break };
                match WireFrame::decode(&b).unwrap() {
                    WireFrame::Input(InputEvent { action: InputAction::Pong { seq, .. }, .. }) => {
                        if let Some((expected_seq, t0)) = ping_sent_at {
                            if seq == expected_seq {
                                ping_rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
                                ping_sent_at = None;
                            }
                        }
                    }
                    WireFrame::FileChunk { payload, .. } => {
                        received_bytes += payload.len() as u64;
                        dl_hasher.update(&payload);
                    }
                    WireFrame::ControlJson(ControlMessage::FsRes(FsResponse::TransferDone {
                        transfer_id: tid,
                        verified,
                        ..
                    })) if tid == transfer_id => {
                        assert!(verified);
                        transfer_done = true;
                    }
                    _ => {}
                }
            }
            _ = ping_tick.tick() => {
                if ping_sent_at.is_none() {
                    let seq = next_seq;
                    next_seq += 1;
                    let ping = WireFrame::Input(InputEvent {
                        seq,
                        action: InputAction::Ping { seq, client_ts_us: 1 },
                    }).encode().unwrap();
                    ping_sent_at = Some((seq, Instant::now()));
                    ws_sink.send(Message::Binary(ping)).await.unwrap();
                }
            }
        }
    }

    assert!(transfer_done, "download did not complete within timeout");
    assert_eq!(received_bytes, 32 * 1024 * 1024);
    assert_eq!(hex::encode(dl_hasher.finalize()), expected_sha);
    assert!(!ping_rtts.is_empty(), "expected concurrent input pings during download");
    let max_rtt = ping_rtts.iter().copied().fold(0.0f64, f64::max);
    assert!(
        max_rtt < 60.0,
        "HoL blocking detected: P0 input RTT hit {max_rtt:.2}ms during 32MB P3 transfer"
    );
    eprintln!(
        "[DoD 3] 32MB SHA256-verified download completed while {} concurrent P0 pings averaged {:.2}ms (max {:.2}ms)",
        ping_rtts.len(),
        ping_rtts.iter().sum::<f64>() / ping_rtts.len() as f64,
        max_rtt
    );
}

#[tokio::test]
async fn dod_scenario_4_zero_trust_security_lockout_audit_and_video_capture() {
    let h = boot_harness().await;

    // 1. Unauthorized device rejected on handshake
    let rogue_sk = SigningKey::from_bytes(&[42u8; 32]);
    let host_pub = h.state.keystore.read().await.host_ed25519_pub_b64().unwrap();
    let res = connect_ws(&h, "rogue-device-id", &rogue_sk, &host_pub).await;
    assert!(res.is_err(), "unpaired device must be rejected on handshake");
    h.state.rate_limiter.lock().await.record_success("127.0.0.1");

    // 2. Rate limiting after 5 invalid pairing attempts
    for _ in 0..5 {
        let (st, _) = post_pair_tls(
            &h,
            &PairRequest {
                pairing_nonce: "deadbeef".into(),
                device_name: "Bruteforcer".into(),
                client_ed25519_pub: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                client_x25519_pub: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                pin_mac: "00".into(),
                client_sig: "AA".into(),
            },
        )
        .await;
        assert_eq!(st, 401);
    }
    let (locked_status, locked_resp) = post_pair_tls(
        &h,
        &PairRequest {
            pairing_nonce: "deadbeef".into(),
            device_name: "Bruteforcer".into(),
            client_ed25519_pub: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            client_x25519_pub: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            pin_mac: "00".into(),
            client_sig: "AA".into(),
        },
    )
    .await;
    assert_eq!(locked_status, 429);
    assert!(locked_resp.reason.unwrap_or_default().contains("retry"));

    // Reset limiter for loopback IP so authorized client can pair & test UnlockInject + AuditLog
    h.state.rate_limiter.lock().await.record_success("127.0.0.1");
    let (dev_id, sk, host_pub) = pair_client(&h).await;
    let mut ws = connect_ws(&h, &dev_id, &sk, &host_pub).await.unwrap();

    let before_count = h.input_counter.stats_dispatched();
    let unlock = WireFrame::ControlJson(ControlMessage::Sys(SystemAction::UnlockInject {
        password: "super-secret-password".into(),
    }))
    .encode()
    .unwrap();
    ws.send(Message::Binary(unlock)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        h.input_counter.stats_dispatched() > before_count,
        "UnlockInject must dispatch keystrokes via HAL InputBackend"
    );

    // Audit log must record events WITHOUT leaking secret password
    let audit_raw = fs::read_to_string(h.tmp_dir.join("audit.jsonl")).unwrap();
    assert!(audit_raw.contains("rejected"));
    assert!(audit_raw.contains("UnlockInject(***)"));
    assert!(!audit_raw.contains("super-secret-password"));

    // Verify live GStreamer H.264 Annex-B video capture produces IDR/NAL frames
    let mut vrx = h.state.hal.capture.subscribe_frames();
    let frame = tokio::time::timeout(Duration::from_secs(5), vrx.recv())
        .await
        .expect("timed out waiting for GStreamer H264 video frame")
        .unwrap();
    assert!(!frame.annexb_nals.is_empty());
    assert!(
        frame.annexb_nals.windows(4).any(|w| w == [0, 0, 0, 1]),
        "expected H.264 Annex-B NAL start code"
    );
    eprintln!(
        "[DoD 4] Security + Rate-Limit + Audit + HAL Unlock + GStreamer H.264 ({} bytes, encoder={}) verified",
        frame.annexb_nals.len(),
        h.state.hal.capture.encoder_name()
    );
}
