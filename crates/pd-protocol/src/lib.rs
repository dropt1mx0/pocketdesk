//! PocketDesk multiplexed wire protocol, binary input codec, and RPC schemas.

pub mod codec;
pub mod messages;

pub use codec::{
    ChannelPriority, FrameDecodeError, InputAction, InputEvent, KeyModifiers, MouseButton,
    WireFrame, CHANNEL_CONTROL, CHANNEL_FILE, CHANNEL_INPUT, CHANNEL_VIDEO,
};
pub use messages::{
    AuditEventSummary, ClipboardMessage, ControlMessage, FileEntry, FsRequest, FsResponse,
    PairPayload, PairRequest, PairResponse, PtyRequest, PtyResponse, PtySessionInfo, RtcSignal,
    SystemAction, TelemetrySnapshot,
};
