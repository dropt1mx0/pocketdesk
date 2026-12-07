use anyhow::Result;
use bytes::Bytes;
use std::process::Stdio;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::time::Instant;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use crate::{EncodedVideoFrame, ScreenCaptureController};

/// Incremental Annex-B H.264 NAL unit & Access Unit splitter for raw `-f h264` pipe streams
/// (used by macOS `avfoundation` and Windows `gdigrab`/`ddagrab` FFmpeg capture backends).
pub struct AnnexBAccessUnitParser {
    buf: Vec<u8>,
    pending_au: Vec<u8>,
    au_has_slice: bool,
    au_is_keyframe: bool,
    seq: u32,
    started_at: Instant,
}

impl Default for AnnexBAccessUnitParser {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnexBAccessUnitParser {
    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(64 * 1024),
            pending_au: Vec::with_capacity(64 * 1024),
            au_has_slice: false,
            au_is_keyframe: false,
            seq: 0,
            started_at: Instant::now(),
        }
    }

    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<EncodedVideoFrame> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();

        loop {
            let Some((first_pos, first_len)) = find_start_code(&self.buf, 0) else {
                break;
            };
            let after_first = first_pos + first_len;
            let Some((next_pos, _)) = find_start_code(&self.buf, after_first) else {
                if first_pos > 0 {
                    self.buf.drain(..first_pos);
                }
                break;
            };

            let nalu_len = next_pos.saturating_sub(after_first);
            if nalu_len > 0 {
                let nal_type = self.buf[after_first] & 0x1F;
                let starts_new_au = match nal_type {
                    9 => !self.pending_au.is_empty(), // AUD starts new AU
                    7 | 8 => self.au_has_slice,       // SPS/PPS after slice starts new AU
                    1..=5 => self.au_has_slice,       // Next VCL slice starts new AU
                    _ => false,
                };
                if starts_new_au {
                    if let Some(frame) = self.emit_pending_au() {
                        out.push(frame);
                    }
                }
                self.pending_au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                self.pending_au.extend_from_slice(&self.buf[after_first..next_pos]);
                if matches!(nal_type, 1..=5) {
                    self.au_has_slice = true;
                }
                if nal_type == 5 {
                    self.au_is_keyframe = true;
                }
            }
            self.buf.drain(..next_pos);
        }

        out
    }

    pub fn flush_au(&mut self) -> Option<EncodedVideoFrame> {
        if let Some((pos, len)) = find_start_code(&self.buf, 0) {
            let nalu = &self.buf[pos + len..];
            if !nalu.is_empty() {
                let nal_type = nalu[0] & 0x1F;
                self.pending_au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                self.pending_au.extend_from_slice(nalu);
                if matches!(nal_type, 1..=5) {
                    self.au_has_slice = true;
                }
                if nal_type == 5 {
                    self.au_is_keyframe = true;
                }
            }
            self.buf.clear();
        }
        self.emit_pending_au()
    }

    fn emit_pending_au(&mut self) -> Option<EncodedVideoFrame> {
        if self.pending_au.is_empty() || !self.au_has_slice {
            self.pending_au.clear();
            self.au_has_slice = false;
            self.au_is_keyframe = false;
            return None;
        }
        self.seq = self.seq.wrapping_add(1);
        let frame = EncodedVideoFrame {
            seq: self.seq,
            is_keyframe: self.au_is_keyframe,
            pts_ms: self.started_at.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            annexb_nals: Bytes::from(std::mem::take(&mut self.pending_au)),
        };
        self.au_has_slice = false;
        self.au_is_keyframe = false;
        Some(frame)
    }
}

fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if i + 4 <= data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                return Some((i, 4));
            }
            if data[i + 2] == 1 {
                return Some((i, 3));
            }
        }
        i += 1;
    }
    None
}

/// Cross-platform FFmpeg low-latency H.264 desktop capture (used on macOS and Windows).
pub struct FfmpegScreenCapture {
    encoder_name: String,
    session_type: String,
    width: u32,
    height: u32,
    bitrate_kbps: AtomicU32,
    tx: broadcast::Sender<EncodedVideoFrame>,
    child: Arc<Mutex<Option<Child>>>,
    stop_flag: Arc<AtomicBool>,
}

impl FfmpegScreenCapture {
    pub async fn start_platform(
        session_type: &str,
        width: u32,
        height: u32,
        prefer_headless: bool,
    ) -> Self {
        let (tx, _) = broadcast::channel(64);
        let encoder_name = probe_ffmpeg_h264_encoder().await;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(None));

        let cap = Self {
            encoder_name: encoder_name.clone(),
            session_type: session_type.to_string(),
            width: width.max(640),
            height: height.max(360),
            bitrate_kbps: AtomicU32::new(2500),
            tx,
            child,
            stop_flag,
        };

        if encoder_name != "unavailable" {
            cap.spawn_pipeline(2500, prefer_headless).await;
        } else {
            warn!(
                session = %session_type,
                "ffmpeg not found in PATH — install ffmpeg for live desktop video capture"
            );
        }
        cap
    }

    async fn spawn_pipeline(&self, kbps: u32, prefer_headless: bool) {
        let args = build_ffmpeg_args(&self.encoder_name, self.width, self.height, kbps, prefer_headless);
        info!(
            encoder = %self.encoder_name,
            session = %self.session_type,
            width = self.width,
            height = self.height,
            "starting FFmpeg low-latency H.264 capture pipeline"
        );

        let mut cmd = Command::new("ffmpeg");
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        match cmd.spawn() {
            Ok(mut c) => {
                let mut stdout = c.stdout.take().expect("piped ffmpeg stdout");
                if let Ok(mut guard) = self.child.lock() {
                    *guard = Some(c);
                }
                let tx = self.tx.clone();
                let stop = Arc::clone(&self.stop_flag);
                tokio::spawn(async move {
                    let mut parser = AnnexBAccessUnitParser::new();
                    let mut chunk = vec![0u8; 32 * 1024];
                    while !stop.load(Ordering::Relaxed) {
                        match stdout.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                for frame in parser.push_bytes(&chunk[..n]) {
                                    let _ = tx.send(frame);
                                }
                            }
                        }
                    }
                    if let Some(frame) = parser.flush_au() {
                        let _ = tx.send(frame);
                    }
                    debug!("FFmpeg capture reader exited");
                });
            }
            Err(e) => {
                warn!(error = %e, "failed to spawn ffmpeg capture process");
            }
        }
    }
}

impl Drop for FfmpegScreenCapture {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut c) = guard.take() {
                let _ = c.start_kill();
            }
        }
    }
}

impl ScreenCaptureController for FfmpegScreenCapture {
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
        self.bitrate_kbps.store(kbps, Ordering::Relaxed);
        Ok(())
    }

    fn force_keyframe(&self) -> Result<()> {
        // Low-latency GOP (-g 30) emits IDR keyframes at least once per second automatically
        Ok(())
    }
}

async fn probe_ffmpeg_h264_encoder() -> String {
    let Ok(out) = Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
    else {
        return "unavailable".into();
    };
    if !out.status.success() {
        return "unavailable".into();
    }
    let list = String::from_utf8_lossy(&out.stdout);
    #[cfg(target_os = "macos")]
    let candidates = ["h264_videotoolbox", "libx264"];
    #[cfg(windows)]
    let candidates = ["h264_nvenc", "h264_qsv", "h264_amf", "libx264"];
    #[cfg(not(any(target_os = "macos", windows)))]
    let candidates = ["libx264"];

    for enc in candidates {
        if list.contains(enc) {
            return enc.to_string();
        }
    }
    "unavailable".into()
}

fn build_ffmpeg_args(
    encoder: &str,
    _width: u32,
    _height: u32,
    kbps: u32,
    prefer_headless: bool,
) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".into(),
        "error".into(),
        "-fflags".into(),
        "nobuffer".into(),
        "-flags".into(),
        "low_delay".into(),
    ];

    if prefer_headless {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "testsrc2=size=1280x720:rate=30".into(),
        ]);
    } else if cfg!(target_os = "macos") {
        args.extend([
            "-f".into(),
            "avfoundation".into(),
            "-framerate".into(),
            "30".into(),
            "-capture_cursor".into(),
            "1".into(),
            "-i".into(),
            "Capture screen 0:none".into(),
        ]);
    } else if cfg!(windows) {
        args.extend([
            "-f".into(),
            "gdigrab".into(),
            "-framerate".into(),
            "30".into(),
            "-draw_mouse".into(),
            "1".into(),
            "-i".into(),
            "desktop".into(),
        ]);
    } else {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "testsrc2=size=1280x720:rate=30".into(),
        ]);
    }

    args.extend([
        "-vf".into(),
        "scale=trunc(iw/2)*2:trunc(ih/2)*2,format=yuv420p".into(),
        "-c:v".into(),
        encoder.to_string(),
        "-g".into(),
        "30".into(),
        "-b:v".into(),
        format!("{kbps}k"),
        "-maxrate".into(),
        format!("{kbps}k"),
        "-bufsize".into(),
        format!("{}k", kbps / 2),
    ]);

    if encoder == "libx264" {
        args.extend([
            "-preset".into(),
            "ultrafast".into(),
            "-tune".into(),
            "zerolatency".into(),
            "-profile:v".into(),
            "constrained_baseline".into(),
        ]);
    } else if encoder == "h264_videotoolbox" {
        args.extend(["-realtime".into(), "true".into(), "-profile:v".into(), "baseline".into()]);
    } else if encoder == "h264_nvenc" {
        args.extend(["-preset".into(), "p1".into(), "-tune".into(), "ull".into()]);
    }

    args.extend(["-f".into(), "h264".into(), "pipe:1".into()]);
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annexb_stream_into_complete_access_units() {
        let mut parser = AnnexBAccessUnitParser::new();
        // Frame 1: SPS (7), PPS (8), IDR (5)
        // Frame 2: non-IDR slice (1)
        // Frame 3: AUD (9), non-IDR slice (1)
        let stream = [
            0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, // SPS
            0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, // PPS
            0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, // IDR
            0, 0, 1, 0x41, 0x9a, 0x22,          // P-frame (3-byte start code)
            0, 0, 0, 1, 0x09, 0x10,             // AUD
            0, 0, 0, 1, 0x41, 0x9b, 0x33,       // P-frame 2
        ];

        // Feed in small irregular chunks to verify streaming boundary handling
        let mut frames = Vec::new();
        for chunk in stream.chunks(5) {
            frames.extend(parser.push_bytes(chunk));
        }
        if let Some(last) = parser.flush_au() {
            frames.push(last);
        }

        assert_eq!(frames.len(), 3);
        assert!(frames[0].is_keyframe);
        assert!(!frames[1].is_keyframe);
        assert!(!frames[2].is_keyframe);
        assert_eq!(frames[0].seq, 1);
        assert_eq!(frames[1].seq, 2);
        assert_eq!(frames[2].seq, 3);
    }
}
