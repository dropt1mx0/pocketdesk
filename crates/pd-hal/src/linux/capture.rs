use anyhow::Result;
use ashpd::desktop::{
    PersistMode,
    screencast::{CursorMode, Screencast, SourceType},
};
use bytes::Bytes;
use std::os::unix::io::{AsRawFd, OwnedFd};
use std::process::Stdio;
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use crate::{EncodedVideoFrame, ScreenCaptureController};

pub struct PortalPipeWireSource {
    pub pw_fd: OwnedFd,
    pub node_id: u32,
    pub width: u32,
    pub height: u32,
}

pub async fn request_screencast_portal() -> Result<PortalPipeWireSource> {
    let proxy = Screencast::new().await?;
    let session = proxy.create_session().await?;
    proxy
        .select_sources(
            &session,
            CursorMode::Embedded,
            SourceType::Monitor | SourceType::Window,
            false,
            None,
            PersistMode::ExplicitlyRevoked,
        )
        .await?;
    let resp = proxy.start(&session, None).await?.response()?;
    let stream = resp
        .streams()
        .first()
        .ok_or_else(|| anyhow::anyhow!("portal screencast returned no streams"))?;
    let fd = proxy.open_pipe_wire_remote(&session).await?;
    let (w, h) = stream.size().unwrap_or((1920, 1080));
    Ok(PortalPipeWireSource {
        pw_fd: fd,
        node_id: stream.pipe_wire_node_id(),
        width: w.max(640) as u32,
        height: h.max(360) as u32,
    })
}

/// Embedded GStreamer PyGObject runner script supporting:
/// - PipeWire (`pipewiresrc`) on Wayland, X11 (`ximagesrc`), or `videotestsrc` headless fallback
/// - Hardware H.264 encoder auto-selection (`vah264enc` -> `vaapih264enc` -> `nvh264enc` -> `x264enc` -> `openh264enc`)
/// - Live bitrate control & on-demand IDR keyframe forcing via stdin JSON without restarting capture
/// - Binary length-prefixed Annex-B NAL output over stdout FD 3 (leaving FD 1 clean or direct pipe)
const GST_BRIDGE_PY: &str = r#"
import json, os, struct, sys, threading
import gi
gi.require_version('Gst', '1.0')
from gi.repository import Gst, GLib
try:
    gi.require_version('GstVideo', '1.0')
    from gi.repository import GstVideo
except Exception:
    GstVideo = None

Gst.init(None)

cfg = json.loads(sys.argv[1])
source_desc = cfg['source_desc']
encoder_name = cfg['encoder_name']
encoder_props = cfg['encoder_props']
out_fd = int(cfg['out_fd'])

pipeline_str = (
    f"{source_desc} ! videoconvert ! video/x-raw,format=I420 ! "
    f"{encoder_name} name=enc {encoder_props} ! "
    f"h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! "
    f"appsink name=sink emit-signals=true sync=false max-buffers=2 drop=true"
)

pipeline = Gst.parse_launch(pipeline_str)
enc = pipeline.get_by_name('enc')
sink = pipeline.get_by_name('sink')

seq = 0
lock = threading.Lock()
start_pts = None

def on_new_sample(appsink):
    global seq, start_pts
    sample = appsink.emit('pull-sample')
    if not sample:
        return Gst.FlowReturn.OK
    buf = sample.get_buffer()
    ok, map_info = buf.map(Gst.MapFlags.READ)
    if not ok:
        return Gst.FlowReturn.OK
    try:
        data = bytes(map_info.data)
        is_delta = bool(buf.get_flags() & Gst.BufferFlags.DELTA_UNIT)
        is_key = 0 if is_delta else 1
        pts_ns = buf.pts if buf.pts != Gst.CLOCK_TIME_NONE else 0
        if start_pts is None:
            start_pts = pts_ns
        pts_ms = int(max(0, (pts_ns - start_pts) // 1_000_000)) & 0xffffffff
        with lock:
            seq = (seq + 1) & 0xffffffff
            hdr = struct.pack('<IBII', len(data), is_key, seq, pts_ms)
            os.write(out_fd, hdr + data)
    except Exception:
        pass
    finally:
        buf.unmap(map_info)
    return Gst.FlowReturn.OK

sink.connect('new-sample', on_new_sample)

def stdin_loop():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            cmd = json.loads(line)
            if cmd.get('cmd') == 'set_bitrate':
                kbps = int(cmd['kbps'])
                if encoder_name in ('x264enc', 'vah264enc', 'vaapih264enc', 'nvh264enc'):
                    enc.set_property('bitrate', kbps)
                elif encoder_name == 'openh264enc':
                    enc.set_property('bitrate', kbps * 1000)
            elif cmd.get('cmd') == 'force_keyframe':
                ev = None
                if GstVideo is not None:
                    ev = GstVideo.video_event_new_downstream_force_key_unit(
                        Gst.CLOCK_TIME_NONE, Gst.CLOCK_TIME_NONE, Gst.CLOCK_TIME_NONE, True, 0
                    )
                else:
                    ev = Gst.Event.new_custom(
                        Gst.EventType.CUSTOM_DOWNSTREAM,
                        Gst.Structure.new_from_string('GstForceKeyUnit,all-headers=(boolean)true')
                    )
                sink_pad = enc.get_static_pad('sink')
                if sink_pad is not None:
                    sink_pad.send_event(ev)
                else:
                    enc.send_event(ev)
        except Exception as exc:
            sys.stderr.write(f"stdin_loop error: {exc}\n")
            sys.stderr.flush()

t = threading.Thread(target=stdin_loop, daemon=True)
t.start()

bus = pipeline.get_bus()
bus.add_signal_watch()
loop = GLib.MainLoop()

def on_bus_message(_bus, msg):
    if msg.type == Gst.MessageType.ERROR:
        err, dbg = msg.parse_error()
        sys.stderr.write(f"GstError: {err} ({dbg})\n")
        sys.stderr.flush()
        loop.quit()
    elif msg.type == Gst.MessageType.EOS:
        loop.quit()

bus.connect('message', on_bus_message)
pipeline.set_state(Gst.State.PLAYING)
try:
    loop.run()
except KeyboardInterrupt:
    pass
pipeline.set_state(Gst.State.NULL)
"#;

pub struct GStreamerCapture {
    encoder_name: String,
    session_type: String,
    width: u32,
    height: u32,
    tx: broadcast::Sender<EncodedVideoFrame>,
    ctrl_stdin: Mutex<Option<ChildStdin>>,
    _child: Mutex<Option<Child>>,
}

impl GStreamerCapture {
    pub async fn start(
        session_type: &str,
        portal_pw: Option<PortalPipeWireSource>,
        prefer_headless: bool,
    ) -> Self {
        let (tx, _) = broadcast::channel(64);
        let (encoder_name, encoder_props) = probe_best_h264_encoder().await;

        let (source_desc, width, height, _keep_fd) = if let Some(pw) = portal_pw {
            let fd_num = pw.pw_fd.as_raw_fd();
            (
                format!(
                    "pipewiresrc fd={fd_num} path={} do-timestamp=true keepalive-time=500 ! video/x-raw,max-framerate=30/1",
                    pw.node_id
                ),
                pw.width,
                pw.height,
                Some(pw.pw_fd),
            )
        } else if !prefer_headless && session_type == "x11" && std::env::var_os("DISPLAY").is_some() {
            (
                "ximagesrc use-damage=0 show-pointer=1 ! video/x-raw,framerate=30/1".to_string(),
                1280,
                720,
                None,
            )
        } else {
            (
                "videotestsrc is-live=true pattern=ball ! video/x-raw,width=1280,height=720,framerate=30/1"
                    .to_string(),
                1280,
                720,
                None,
            )
        };

        let cfg_json = serde_json::json!({
            "source_desc": source_desc,
            "encoder_name": encoder_name,
            "encoder_props": encoder_props,
            "out_fd": 1
        })
        .to_string();

        info!(
            encoder = %encoder_name,
            session = %session_type,
            width,
            height,
            "starting GStreamer low-latency H.264 capture pipeline"
        );

        let mut cmd = Command::new("python3");
        cmd.arg("-c")
            .arg(GST_BRIDGE_PY)
            .arg(&cfg_json)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(ref fd) = _keep_fd {
            // Clear CLOEXEC on PipeWire remote fd so child python3 inherits it
            let raw = fd.as_raw_fd();
            unsafe {
                let flags = libc::fcntl(raw, libc::F_GETFD);
                if flags >= 0 {
                    libc::fcntl(raw, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
                }
            }
        }

        match cmd.spawn() {
            Ok(mut child) => {
                let stdin = child.stdin.take();
                let mut stdout = child.stdout.take().expect("piped stdout");
                if let Some(stderr) = child.stderr.take() {
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(stderr).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if !line.trim().is_empty() {
                                warn!(pipeline = %line, "GStreamer capture stderr");
                            }
                        }
                    });
                }
                let tx_clone = tx.clone();

                tokio::spawn(async move {
                    let _hold_fd = _keep_fd;
                    let mut hdr = [0u8; 13];
                    loop {
                        if stdout.read_exact(&mut hdr).await.is_err() {
                            break;
                        }
                        let len = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                        let is_keyframe = hdr[4] != 0;
                        let seq = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]);
                        let pts_ms = u32::from_le_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]);
                        if len == 0 || len > 8 * 1024 * 1024 {
                            continue;
                        }
                        let mut payload = vec![0u8; len];
                        if stdout.read_exact(&mut payload).await.is_err() {
                            break;
                        }
                        let _ = tx_clone.send(EncodedVideoFrame {
                            seq,
                            is_keyframe,
                            pts_ms,
                            annexb_nals: Bytes::from(payload),
                        });
                    }
                    debug!("GStreamer video reader loop exited");
                });

                Self {
                    encoder_name,
                    session_type: session_type.to_string(),
                    width,
                    height,
                    tx,
                    ctrl_stdin: Mutex::new(stdin),
                    _child: Mutex::new(Some(child)),
                }
            }
            Err(e) => {
                warn!(error = %e, "failed to start PyGObject GStreamer pipeline");
                Self {
                    encoder_name: "unavailable".into(),
                    session_type: session_type.to_string(),
                    width,
                    height,
                    tx,
                    ctrl_stdin: Mutex::new(None),
                    _child: Mutex::new(None),
                }
            }
        }
    }
}

impl ScreenCaptureController for GStreamerCapture {
    fn encoder_name(&self) -> &str {
        &self.encoder_name
    }

    fn session_type(&self) -> &str {
        &self.session_type
    }

    fn resolution(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn subscribe_frames(&self) -> broadcast::Receiver<EncodedVideoFrame> {
        self.tx.subscribe()
    }

    fn set_bitrate_kbps(&self, kbps: u32) -> Result<()> {
        let mut guard = self.ctrl_stdin.lock().map_err(|_| anyhow::anyhow!("stdin lock"))?;
        if let Some(ref mut stdin) = *guard {
            let line = format!("{{\"cmd\":\"set_bitrate\",\"kbps\":{kbps}}}\n");
            let _ = tokio::runtime::Handle::try_current().map(|h| {
                // Spawn non-blocking write so caller never stalls
                let bytes = line.into_bytes();
                let fd = stdin.as_raw_fd();
                h.spawn_blocking(move || unsafe {
                    let _ = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
                });
            });
        }
        Ok(())
    }

    fn force_keyframe(&self) -> Result<()> {
        let mut guard = self.ctrl_stdin.lock().map_err(|_| anyhow::anyhow!("stdin lock"))?;
        if let Some(ref mut stdin) = *guard {
            let line = "{\"cmd\":\"force_keyframe\"}\n";
            let bytes = line.as_bytes();
            let fd = stdin.as_raw_fd();
            unsafe {
                let _ = libc::write(fd, bytes.as_ptr().cast(), bytes.len());
            }
        }
        Ok(())
    }
}

async fn probe_best_h264_encoder() -> (String, String) {
    // Check hardware encoders first (Intel/AMD VA-API, NVIDIA NVENC, V4L2), then low-latency software
    let candidates = [
        ("vah264enc", "bitrate=2500 key-int-max=60"),
        ("vaapih264enc", "bitrate=2500 keyframe-period=60 rate-control=cbr"),
        ("nvh264enc", "bitrate=2500 zerolatency=true preset=low-latency-hq"),
        ("x264enc", "tune=zerolatency speed-preset=ultrafast bitrate=2500 key-int-max=60 bframes=0"),
        ("openh264enc", "bitrate=2500000 complexity=low"),
    ];

    for (name, props) in candidates {
        if let Ok(out) = Command::new("gst-inspect-1.0")
            .arg(name)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
        {
            if out.success() {
                // For VA-API elements, also ensure /dev/dri/renderD* actually supports H264 encode via quick test
                if name.starts_with("va") {
                    if let Ok(st) = Command::new("gst-launch-1.0")
                        .args([
                            "videotestsrc",
                            "num-buffers=2",
                            "!",
                            "video/x-raw,width=320,height=240",
                            "!",
                            "videoconvert",
                            "!",
                            name,
                            "!",
                            "fakesink",
                        ])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .await
                    {
                        if !st.success() {
                            continue;
                        }
                    }
                }
                return (name.to_string(), props.to_string());
            }
        }
    }
    ("x264enc".into(), "tune=zerolatency speed-preset=ultrafast bitrate=2000".into())
}
