use anyhow::Result;
use pd_hal::{EncodedVideoFrame, InputBackend, ScreenCaptureController};
use pd_protocol::{InputAction, InputEvent, WireFrame};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use str0m::bwe::{Bitrate, BweKind};
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::channel::{ChannelConfig, ChannelId, Reliability};
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, mpsc};
use tracing::{debug, info, warn};

pub enum RtcCmd {
    AcceptAnswer(String),
    AddRemoteIce(String),
    Close,
}

pub struct RtcSessionHandle {
    pub cmd_tx: mpsc::UnboundedSender<RtcCmd>,
    pub rtc_connected: Arc<AtomicBool>,
}

/// Discovers the best LAN interface IPv4 address for WebRTC ICE host candidates.
pub fn select_lan_ip() -> IpAddr {
    if let Ok(sock) = StdUdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                if !local.ip().is_loopback() {
                    return local.ip();
                }
            }
        }
    }
    IpAddr::V4(Ipv4Addr::LOCALHOST)
}

/// Sends a lightweight RFC 5389 STUN Binding Request over the shared UDP socket
/// to discover the public NAT-mapped (server-reflexive) address for NAT traversal.
async fn discover_stun_reflexive(sock: &UdpSocket, stun_server: &str) -> Option<SocketAddr> {
    let target: SocketAddr = tokio::net::lookup_host(stun_server).await.ok()?.next()?;
    let mut req = [0u8; 20];
    // STUN Binding Request type 0x0001, length 0, magic cookie 0x2112A442
    req[0] = 0x00;
    req[1] = 0x01;
    req[4] = 0x21;
    req[5] = 0x12;
    req[6] = 0xA4;
    req[7] = 0x42;
    let tx_id: [u8; 12] = rand::random();
    req[8..20].copy_from_slice(&tx_id);

    sock.send_to(&req, target).await.ok()?;
    let mut buf = [0u8; 512];
    let (n, _) = tokio::time::timeout(Duration::from_millis(350), sock.recv_from(&mut buf))
        .await
        .ok()?
        .ok()?;
    if n < 20 || buf[0] != 0x01 || buf[1] != 0x01 || buf[8..20] != tx_id {
        return None;
    }

    // Parse STUN attributes looking for XOR-MAPPED-ADDRESS (0x0020) or MAPPED-ADDRESS (0x0001)
    let mut idx = 20;
    while idx + 4 <= n {
        let attr_type = u16::from_be_bytes([buf[idx], buf[idx + 1]]);
        let attr_len = u16::from_be_bytes([buf[idx + 2], buf[idx + 3]]) as usize;
        idx += 4;
        if idx + attr_len > n {
            break;
        }
        if attr_type == 0x0020 && attr_len >= 8 && buf[idx + 1] == 0x01 {
            let port = u16::from_be_bytes([buf[idx + 2], buf[idx + 3]]) ^ 0x2112;
            let ip_bytes = [
                buf[idx + 4] ^ 0x21,
                buf[idx + 5] ^ 0x12,
                buf[idx + 6] ^ 0xA4,
                buf[idx + 7] ^ 0x42,
            ];
            return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip_bytes)), port));
        } else if attr_type == 0x0001 && attr_len >= 8 && buf[idx + 1] == 0x01 {
            let port = u16::from_be_bytes([buf[idx + 2], buf[idx + 3]]);
            let ip_bytes = [buf[idx + 4], buf[idx + 5], buf[idx + 6], buf[idx + 7]];
            return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip_bytes)), port));
        }
        idx += (attr_len + 3) & !3;
    }
    None
}

pub async fn start_webrtc_offer(
    input: Arc<dyn InputBackend>,
    capture: Arc<dyn ScreenCaptureController>,
    on_control_dc: mpsc::Sender<Vec<u8>>,
    on_file_dc: mpsc::Sender<Vec<u8>>,
) -> Result<(String, RtcSessionHandle)> {
    let lan_ip = select_lan_ip();
    let bind_addr = SocketAddr::new(lan_ip, 0);
    let socket = UdpSocket::bind(bind_addr).await?;
    let local_addr = socket.local_addr()?;

    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_h264(true)
        .enable_bwe(Some(Bitrate::kbps(2500)))
        .build(Instant::now());

    if let Ok(host_cand) = Candidate::host(local_addr, "udp") {
        rtc.add_local_candidate(host_cand);
    }

    if let Some(srflx) = discover_stun_reflexive(&socket, "stun.l.google.com:19302").await {
        info!(%srflx, "STUN NAT traversal discovered server-reflexive address");
        if let Ok(srflx_cand) = Candidate::server_reflexive(srflx, local_addr, "udp") {
            rtc.add_local_candidate(srflx_cand);
        }
    }

    let mut change = rtc.sdp_api();
    let video_mid: Mid = change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);

    // 3 Prioritized WebRTC DataChannels
    let input_cid = change.add_channel_with_config(ChannelConfig {
        label: "pd-input".into(),
        ordered: false,
        reliability: Reliability::MaxRetransmits { retransmits: 0 },
        ..Default::default()
    });
    let control_cid = change.add_channel("pd-control".into());
    let files_cid = change.add_channel("pd-files".into());

    let (offer, pending): (SdpOffer, Option<SdpPendingOffer>) = match change.apply() {
        Some((o, p)) => (o, Some(p)),
        None => anyhow::bail!("failed to generate WebRTC SDP offer"),
    };
    let offer_sdp = offer.to_sdp_string();

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<RtcCmd>();
    let rtc_connected = Arc::new(AtomicBool::new(false));
    let rtc_connected_task = Arc::clone(&rtc_connected);
    let mut video_rx: broadcast::Receiver<EncodedVideoFrame> = capture.subscribe_frames();

    tokio::spawn(async move {
        let mut pending_offer = pending;
        let mut recv_buf = vec![0u8; 4096];
        let mut connected = false;
        let mut input_channel_id: Option<ChannelId> = Some(input_cid);
        let mut control_channel_id: Option<ChannelId> = Some(control_cid);
        let mut files_channel_id: Option<ChannelId> = Some(files_cid);
        let mut first_pts_ms: Option<u32> = None;
        let mut last_bwe_update = Instant::now();

        loop {
            let timeout_inst = loop {
                match rtc.poll_output() {
                    Ok(Output::Timeout(t)) => break t,
                    Ok(Output::Transmit(tx)) => {
                        let _ = socket.send_to(&tx.contents, tx.destination).await;
                    }
                    Ok(Output::Event(ev)) => match ev {
                        Event::Connected => {
                            connected = true;
                            rtc_connected_task.store(true, Ordering::Relaxed);
                            let _ = capture.force_keyframe();
                            info!("WebRTC DTLS/SRTP + SCTP connection established");
                        }
                        Event::IceConnectionStateChange(IceConnectionState::Disconnected)
                        | Event::Closed => {
                            rtc_connected_task.store(false, Ordering::Relaxed);
                            debug!("WebRTC peer disconnected");
                            return;
                        }
                        Event::ChannelOpen(cid, label) => {
                            match label.as_str() {
                                "pd-input" => input_channel_id = Some(cid),
                                "pd-control" => control_channel_id = Some(cid),
                                "pd-files" => files_channel_id = Some(cid),
                                _ => {}
                            }
                        }
                        Event::ChannelData(cdata) => {
                            if Some(cdata.id) == input_channel_id {
                                if let Ok(ev) = InputEvent::decode_payload(&cdata.data) {
                                    if let InputAction::Ping { seq, client_ts_us } = ev.action {
                                        let host_us = SystemTime::now()
                                            .duration_since(UNIX_EPOCH)
                                            .map_or(0, |d| d.as_micros() as u64);
                                        let pong = WireFrame::Input(InputEvent {
                                            seq,
                                            action: InputAction::Pong {
                                                seq,
                                                client_ts_us,
                                                host_dispatch_us: host_us,
                                            },
                                        });
                                        let mut b = bytes::BytesMut::with_capacity(24);
                                        if let WireFrame::Input(p) = pong {
                                            p.encode_payload(&mut b);
                                            if let Some(mut ch) = rtc.channel(cdata.id) {
                                                let _ = ch.write(true, &b);
                                            }
                                        }
                                    } else {
                                        let _ = input.dispatch(&ev.action);
                                    }
                                }
                            } else if Some(cdata.id) == control_channel_id {
                                let _ = on_control_dc.try_send(cdata.data);
                            } else if Some(cdata.id) == files_channel_id {
                                let _ = on_file_dc.try_send(cdata.data);
                            }
                        }
                        Event::KeyframeRequest(_) => {
                            let _ = capture.force_keyframe();
                        }
                        Event::EgressBitrateEstimate(bwe) => {
                            if last_bwe_update.elapsed() > Duration::from_secs(2) {
                                let est = match bwe {
                                    BweKind::Twcc { estimate, .. } => estimate,
                                    BweKind::Remb { estimate, .. } => estimate,
                                    _ => Bitrate::kbps(2500),
                                };
                                let kbps = (est.as_u64() / 1000).clamp(500, 8000) as u32;
                                let _ = capture.set_bitrate_kbps(kbps);
                                last_bwe_update = Instant::now();
                            }
                        }
                        _ => {}
                    },
                    Err(e) => {
                        rtc_connected_task.store(false, Ordering::Relaxed);
                        warn!(error = %e, "str0m poll_output error");
                        return;
                    }
                }
            };

            let sleep_dur = timeout_inst
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));

            tokio::select! {
                biased;
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        RtcCmd::AcceptAnswer(sdp) => {
                            if let Some(pend) = pending_offer.take() {
                                if let Ok(ans) = SdpAnswer::from_sdp_string(&sdp) {
                                    if let Err(e) = rtc.sdp_api().accept_answer(pend, ans) {
                                        warn!(error = %e, "failed to accept WebRTC SDP answer");
                                    }
                                }
                            }
                        }
                        RtcCmd::AddRemoteIce(cand_str) => {
                            let normalized = cand_str.strip_prefix("a=").unwrap_or(&cand_str);
                            if let Ok(c) = Candidate::from_sdp_string(normalized) {
                                rtc.add_remote_candidate(c);
                            }
                        }
                        RtcCmd::Close => {
                            rtc_connected_task.store(false, Ordering::Relaxed);
                            rtc.disconnect();
                            return;
                        }
                    }
                }
                recv_res = socket.recv_from(&mut recv_buf) => {
                    if let Ok((n, src)) = recv_res {
                        if let Ok(recv) = Receive::new(Protocol::Udp, src, local_addr, &recv_buf[..n]) {
                            let _ = rtc.handle_input(Input::Receive(Instant::now(), recv));
                        }
                    }
                }
                frame_res = video_rx.recv() => {
                    if connected {
                        if let Ok(frame) = frame_res {
                            let remote_pts = rtc
                                .media(video_mid)
                                .map(|m| m.remote_pts().to_vec())
                                .unwrap_or_default();
                            let pt_opt = remote_pts
                                .iter()
                                .copied()
                                .find(|pt| {
                                    rtc.codec_config().params().iter().any(|p| {
                                        p.pt() == *pt && p.spec().format.packetization_mode == Some(1)
                                    })
                                })
                                .or_else(|| remote_pts.first().copied());
                            if let Some(pt) = pt_opt {
                                let base_pts = *first_pts_ms.get_or_insert(frame.pts_ms);
                                let rel_ms = frame.pts_ms.saturating_sub(base_pts);
                                let rtp_ts = u64::from(rel_ms).saturating_mul(90);
                                if let Some(writer) = rtc.writer(video_mid) {
                                    if let Err(e) = writer.write(
                                        pt,
                                        Instant::now(),
                                        MediaTime::from_90khz(rtp_ts),
                                        frame.annexb_nals.to_vec(),
                                    ) {
                                        debug!(error = %e, "WebRTC video frame write error");
                                    }
                                }
                            }
                        }
                    }
                }
                _ = tokio::time::sleep(sleep_dur) => {
                    let _ = rtc.handle_input(Input::Timeout(Instant::now()));
                }
            }
        }
    });

    Ok((
        offer_sdp,
        RtcSessionHandle {
            cmd_tx,
            rtc_connected,
        },
    ))
}
