use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairPayload {
    pub version: u8,
    pub host_id: String,
    pub host_name: String,
    pub endpoints: Vec<String>,
    pub spki_sha256: String,
    pub host_ed25519_pub: String,
    pub host_x25519_pub: String,
    pub pairing_nonce: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairRequest {
    pub pairing_nonce: String,
    pub device_name: String,
    pub client_ed25519_pub: String,
    pub client_x25519_pub: String,
    /// Hex HMAC-SHA256(HKDF(X25519 || PIN), client_ed25519_pub || spki_sha256 || pairing_nonce)
    pub pin_mac: String,
    /// Base64 Ed25519 signature over `pairing_nonce || spki_sha256 || host_x25519_pub`
    pub client_sig: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairResponse {
    pub accepted: bool,
    pub device_id: Option<String>,
    pub host_id: Option<String>,
    pub host_ed25519_pub: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RtcSignal {
    Offer { sdp: String },
    Answer { sdp: String },
    IceCandidate { candidate: String, mid: Option<String> },
    RequestOffer { width: u32, height: u32, fps: u32, bitrate_kbps: u32 },
    SetBitrate { bitrate_kbps: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PtyRequest {
    Open {
        session_id: Option<Uuid>,
        cols: u16,
        rows: u16,
        shell: Option<String>,
    },
    Attach {
        session_id: Uuid,
        last_seq: u64,
        cols: u16,
        rows: u16,
    },
    Resize {
        session_id: Uuid,
        cols: u16,
        rows: u16,
    },
    Signal {
        session_id: Uuid,
        signal: String,
    },
    Close {
        session_id: Uuid,
    },
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PtySessionInfo {
    pub session_id: Uuid,
    pub shell: String,
    pub cols: u16,
    pub rows: u16,
    pub current_seq: u64,
    pub alive: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PtyResponse {
    Opened {
        session: PtySessionInfo,
        replay_b64: String,
    },
    Sessions {
        sessions: Vec<PtySessionInfo>,
    },
    Closed {
        session_id: Uuid,
        exit_code: Option<u32>,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mode: u32,
    pub mode_str: String,
    pub modified_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FsRequest {
    List { path: Option<String>, show_hidden: bool },
    Stat { path: String },
    Mkdir { path: String },
    Delete { path: String },
    StartDownload {
        transfer_id: Uuid,
        path: String,
        offset: u64,
        chunk_size: u32,
    },
    CancelTransfer { transfer_id: Uuid },
    StartUpload {
        transfer_id: Uuid,
        path: String,
        total_size: u64,
        offset: u64,
        expected_sha256: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FsResponse {
    Listing {
        cwd: String,
        parent: Option<String>,
        entries: Vec<FileEntry>,
    },
    Entry(FileEntry),
    Ok {
        message: String,
    },
    DownloadReady {
        transfer_id: Uuid,
        total_size: u64,
        offset: u64,
        file_sha256: String,
    },
    UploadReady {
        transfer_id: Uuid,
        accepted_offset: u64,
    },
    TransferDone {
        transfer_id: Uuid,
        bytes_transferred: u64,
        sha256: String,
        verified: bool,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub timestamp_ms: i64,
    pub cpu_percent: f32,
    pub ram_used_bytes: u64,
    pub ram_total_bytes: u64,
    pub disk_used_bytes: u64,
    pub disk_total_bytes: u64,
    pub temp_celsius: Option<f32>,
    pub battery_percent: Option<f32>,
    pub battery_charging: Option<bool>,
    pub volume_percent: Option<u8>,
    pub volume_muted: Option<bool>,
    pub brightness_percent: Option<u8>,
    pub wakelock_active: bool,
    pub session_type: String,
    pub encoder_name: String,
    pub uptime_secs: u64,
    #[serde(default)]
    pub keyboard_layout: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SystemAction {
    GetTelemetry,
    SetVolume { percent: u8, muted: bool },
    SetBrightness { percent: u8 },
    LockScreen,
    UnlockInject { password: String },
    SetWakeLock { enabled: bool },
    SwitchLayout,
    Reboot { confirm: bool },
    Shutdown { confirm: bool },
    StopAgent { confirm: bool },
    WakeOnLan { mac: String, broadcast_ip: Option<String> },
    GetAuditLog { limit: usize },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ClipboardMessage {
    SetHostClipboard { text: String },
    HostClipboardChanged { text: String, seq: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditEventSummary {
    pub timestamp_ms: i64,
    pub event_type: String,
    pub peer_ip: String,
    pub device_id: Option<String>,
    pub outcome: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum ControlMessage {
    AuthChallenge {
        host_id: String,
        host_name: String,
        host_ed25519_pub: String,
        nonce_b64: String,
        timestamp_ms: i64,
        spki_sha256: String,
        host_sig: String,
    },
    AuthResponse {
        device_id: String,
        client_ed25519_pub: String,
        client_sig: String,
    },
    AuthAck {
        session_id: Uuid,
        host_id: String,
        session_type: String,
        input_backend: String,
        video_backend: String,
        screen_width: u32,
        screen_height: u32,
    },
    AuthReject {
        reason: String,
        retry_after_secs: Option<u64>,
    },
    Rtc(RtcSignal),
    PtyReq(PtyRequest),
    PtyRes(PtyResponse),
    FsReq(FsRequest),
    FsRes(FsResponse),
    Sys(SystemAction),
    SysResult {
        ok: bool,
        message: String,
        audit_events: Option<Vec<AuditEventSummary>>,
    },
    Telemetry(TelemetrySnapshot),
    Clipboard(ClipboardMessage),
    Heartbeat { ts_ms: i64 },
    HeartbeatAck { ts_ms: i64 },
}

impl ControlMessage {
    pub fn is_interactive_priority(&self) -> bool {
        matches!(
            self,
            ControlMessage::AuthChallenge { .. }
                | ControlMessage::AuthResponse { .. }
                | ControlMessage::AuthAck { .. }
                | ControlMessage::AuthReject { .. }
                | ControlMessage::Rtc(_)
                | ControlMessage::PtyReq(_)
                | ControlMessage::PtyRes(_)
                | ControlMessage::Heartbeat { .. }
                | ControlMessage::HeartbeatAck { .. }
        )
    }
}
