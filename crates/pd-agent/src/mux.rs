use axum::extract::ws::{Message, WebSocket};
use bytes::Bytes;
use futures_util::{SinkExt, stream::SplitSink};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Strict 4-Tier QoS Multiplexed Sender (Prevents Head-of-Line Blocking).
/// P0 Input always preempts P1 Interactive PTY/Signaling, P2 Telemetry/Control, and P3 File Chunks.
#[derive(Clone)]
pub struct MuxSender {
    pub p0_input: mpsc::UnboundedSender<Bytes>,
    pub p1_interactive: mpsc::Sender<Bytes>,
    pub p2_control: mpsc::Sender<Bytes>,
    pub p3_bulk: mpsc::Sender<Bytes>,
}

pub fn spawn_mux_writer(mut ws_sink: SplitSink<WebSocket, Message>) -> (MuxSender, JoinHandle<()>) {
    let (p0_tx, mut p0_rx) = mpsc::unbounded_channel::<Bytes>();
    let (p1_tx, mut p1_rx) = mpsc::channel::<Bytes>(256);
    let (p2_tx, mut p2_rx) = mpsc::channel::<Bytes>(64);
    let (p3_tx, mut p3_rx) = mpsc::channel::<Bytes>(2);

    let handle = tokio::spawn(async move {
        let mut p0_open = true;
        let mut p1_open = true;
        let mut p2_open = true;
        let mut p3_open = true;

        while p0_open || p1_open || p2_open || p3_open {
            let next: Option<Bytes> = tokio::select! {
                biased;
                v = p0_rx.recv(), if p0_open => {
                    if v.is_none() { p0_open = false; continue; }
                    v
                }
                v = p1_rx.recv(), if p1_open => {
                    if v.is_none() { p1_open = false; continue; }
                    v
                }
                v = p2_rx.recv(), if p2_open => {
                    if v.is_none() { p2_open = false; continue; }
                    v
                }
                v = p3_rx.recv(), if p3_open => {
                    if v.is_none() { p3_open = false; continue; }
                    v
                }
            };
            if let Some(frame) = next {
                if ws_sink.send(Message::Binary(frame)).await.is_err() {
                    break;
                }
            }
        }
        let _ = ws_sink.close().await;
    });

    (
        MuxSender {
            p0_input: p0_tx,
            p1_interactive: p1_tx,
            p2_control: p2_tx,
            p3_bulk: p3_tx,
        },
        handle,
    )
}
