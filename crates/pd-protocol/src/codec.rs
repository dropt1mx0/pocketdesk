use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const CHANNEL_INPUT: u8 = 0x01;
pub const CHANNEL_CONTROL: u8 = 0x02;
pub const CHANNEL_FILE: u8 = 0x03;
pub const CHANNEL_VIDEO: u8 = 0x04;

pub const PTY_SUBFRAME_DATA: u8 = 0x10;
pub const CONTROL_SUBFRAME_JSON: u8 = 0x11;
pub const FILE_SUBFRAME_CHUNK: u8 = 0x20;
pub const VIDEO_SUBFRAME_H264: u8 = 0x30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum ChannelPriority {
    /// P0: Ultra-low-latency mouse, keyboard, and RTT probe frames.
    Input = 0,
    /// P1: Interactive PTY terminal I/O and signaling.
    Interactive = 1,
    /// P2: System telemetry, clipboard sync, and RPC responses.
    Control = 2,
    /// P3: Chunked file upload/download (yields to P0-P2).
    BulkFile = 3,
}

#[derive(Debug, Error)]
pub enum FrameDecodeError {
    #[error("frame too short: expected at least {expected} bytes, got {actual}")]
    TooShort { expected: usize, actual: usize },
    #[error("unknown channel id: {0:#x}")]
    UnknownChannel(u8),
    #[error("unknown input opcode: {0:#x}")]
    UnknownInputOpcode(u8),
    #[error("unknown mouse button: {0}")]
    UnknownMouseButton(u8),
    #[error("invalid UTF-8 payload")]
    InvalidUtf8,
    #[error("invalid JSON control payload: {0}")]
    InvalidJson(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum MouseButton {
    Left = 1,
    Right = 2,
    Middle = 3,
    Back = 4,
    Forward = 5,
}

impl TryFrom<u8> for MouseButton {
    type Error = FrameDecodeError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Left),
            2 => Ok(Self::Right),
            3 => Ok(Self::Middle),
            4 => Ok(Self::Back),
            5 => Ok(Self::Forward),
            other => Err(FrameDecodeError::UnknownMouseButton(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeyModifiers(pub u8);

impl KeyModifiers {
    pub const CTRL: u8 = 1 << 0;
    pub const ALT: u8 = 1 << 1;
    pub const SHIFT: u8 = 1 << 2;
    pub const SUPER: u8 = 1 << 3;

    pub fn has(self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputAction {
    /// Relative pointer displacement (ideal for virtual trackpad mode).
    MouseMoveRel { dx: i16, dy: i16 },
    /// Normalized absolute coordinates 0..=65535 (direct touch + magnifier mode).
    MouseMoveAbs { x_norm: u16, y_norm: u16 },
    /// Mouse button press or release.
    MouseButton { button: MouseButton, pressed: bool },
    /// High-resolution scroll wheel delta.
    Scroll { dx: i16, dy: i16 },
    /// Canonical Linux evdev / HID keycode event.
    Key {
        code: u16,
        pressed: bool,
        modifiers: KeyModifiers,
    },
    /// UTF-8 text injection for mobile IME / soft keyboard words.
    Text { text: String },
    /// Latency measurement probe (echoed directly from host P0 handler).
    Ping { seq: u32, client_ts_us: u64 },
    /// Latency measurement response from host.
    Pong {
        seq: u32,
        client_ts_us: u64,
        host_dispatch_us: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputEvent {
    pub seq: u32,
    pub action: InputAction,
}

impl InputEvent {
    /// Encodes an input event into compact binary wire bytes (without the outer channel byte).
    pub fn encode_payload(&self, buf: &mut BytesMut) {
        match &self.action {
            InputAction::MouseMoveRel { dx, dy } => {
                buf.put_u8(0x01);
                buf.put_u32_le(self.seq);
                buf.put_i16_le(*dx);
                buf.put_i16_le(*dy);
            }
            InputAction::MouseMoveAbs { x_norm, y_norm } => {
                buf.put_u8(0x02);
                buf.put_u32_le(self.seq);
                buf.put_u16_le(*x_norm);
                buf.put_u16_le(*y_norm);
            }
            InputAction::MouseButton { button, pressed } => {
                buf.put_u8(0x03);
                buf.put_u32_le(self.seq);
                buf.put_u8(*button as u8);
                buf.put_u8(u8::from(*pressed));
            }
            InputAction::Scroll { dx, dy } => {
                buf.put_u8(0x04);
                buf.put_u32_le(self.seq);
                buf.put_i16_le(*dx);
                buf.put_i16_le(*dy);
            }
            InputAction::Key {
                code,
                pressed,
                modifiers,
            } => {
                buf.put_u8(0x05);
                buf.put_u32_le(self.seq);
                buf.put_u16_le(*code);
                buf.put_u8(u8::from(*pressed));
                buf.put_u8(modifiers.0);
            }
            InputAction::Text { text } => {
                let raw = text.as_bytes();
                let len = u16::try_from(raw.len()).unwrap_or(u16::MAX);
                buf.put_u8(0x06);
                buf.put_u32_le(self.seq);
                buf.put_u16_le(len);
                buf.put_slice(&raw[..len as usize]);
            }
            InputAction::Ping { seq, client_ts_us } => {
                buf.put_u8(0x07);
                buf.put_u32_le(*seq);
                buf.put_u64_le(*client_ts_us);
            }
            InputAction::Pong {
                seq,
                client_ts_us,
                host_dispatch_us,
            } => {
                buf.put_u8(0x08);
                buf.put_u32_le(*seq);
                buf.put_u64_le(*client_ts_us);
                buf.put_u64_le(*host_dispatch_us);
            }
        }
    }

    pub fn decode_payload(mut data: &[u8]) -> Result<Self, FrameDecodeError> {
        if data.len() < 5 {
            return Err(FrameDecodeError::TooShort {
                expected: 5,
                actual: data.len(),
            });
        }
        let op = data.get_u8();
        let seq = data.get_u32_le();
        let action = match op {
            0x01 => {
                if data.len() < 4 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 9,
                        actual: 5 + data.len(),
                    });
                }
                InputAction::MouseMoveRel {
                    dx: data.get_i16_le(),
                    dy: data.get_i16_le(),
                }
            }
            0x02 => {
                if data.len() < 4 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 9,
                        actual: 5 + data.len(),
                    });
                }
                InputAction::MouseMoveAbs {
                    x_norm: data.get_u16_le(),
                    y_norm: data.get_u16_le(),
                }
            }
            0x03 => {
                if data.len() < 2 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 7,
                        actual: 5 + data.len(),
                    });
                }
                let button = MouseButton::try_from(data.get_u8())?;
                let pressed = data.get_u8() != 0;
                InputAction::MouseButton { button, pressed }
            }
            0x04 => {
                if data.len() < 4 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 9,
                        actual: 5 + data.len(),
                    });
                }
                InputAction::Scroll {
                    dx: data.get_i16_le(),
                    dy: data.get_i16_le(),
                }
            }
            0x05 => {
                if data.len() < 4 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 9,
                        actual: 5 + data.len(),
                    });
                }
                let code = data.get_u16_le();
                let pressed = data.get_u8() != 0;
                let modifiers = KeyModifiers(data.get_u8());
                InputAction::Key {
                    code,
                    pressed,
                    modifiers,
                }
            }
            0x06 => {
                if data.len() < 2 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 7,
                        actual: 5 + data.len(),
                    });
                }
                let len = data.get_u16_le() as usize;
                if data.len() < len {
                    return Err(FrameDecodeError::TooShort {
                        expected: 7 + len,
                        actual: 7 + data.len(),
                    });
                }
                let text = std::str::from_utf8(&data[..len])
                    .map_err(|_| FrameDecodeError::InvalidUtf8)?
                    .to_string();
                InputAction::Text { text }
            }
            0x07 => {
                if data.len() < 8 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 13,
                        actual: 5 + data.len(),
                    });
                }
                InputAction::Ping {
                    seq,
                    client_ts_us: data.get_u64_le(),
                }
            }
            0x08 => {
                if data.len() < 16 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 21,
                        actual: 5 + data.len(),
                    });
                }
                InputAction::Pong {
                    seq,
                    client_ts_us: data.get_u64_le(),
                    host_dispatch_us: data.get_u64_le(),
                }
            }
            other => return Err(FrameDecodeError::UnknownInputOpcode(other)),
        };
        Ok(Self { seq, action })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum WireFrame {
    Input(InputEvent),
    PtyData {
        session_id: Uuid,
        seq: u64,
        data: Bytes,
    },
    ControlJson(crate::ControlMessage),
    FileChunk {
        transfer_id: Uuid,
        offset: u64,
        total_size: u64,
        is_eof: bool,
        is_upload: bool,
        sha256: [u8; 32],
        payload: Bytes,
    },
    VideoFrame {
        seq: u32,
        is_keyframe: bool,
        pts_ms: u32,
        payload: Bytes,
    },
}

impl WireFrame {
    pub fn priority(&self) -> ChannelPriority {
        match self {
            WireFrame::Input(_) => ChannelPriority::Input,
            WireFrame::PtyData { .. } => ChannelPriority::Interactive,
            WireFrame::ControlJson(msg) => {
                if msg.is_interactive_priority() {
                    ChannelPriority::Interactive
                } else {
                    ChannelPriority::Control
                }
            }
            WireFrame::VideoFrame { .. } => ChannelPriority::Interactive,
            WireFrame::FileChunk { .. } => ChannelPriority::BulkFile,
        }
    }

    pub fn encode(&self) -> Result<Bytes, serde_json::Error> {
        let mut buf = BytesMut::with_capacity(64);
        match self {
            WireFrame::Input(ev) => {
                buf.put_u8(CHANNEL_INPUT);
                ev.encode_payload(&mut buf);
            }
            WireFrame::PtyData {
                session_id,
                seq,
                data,
            } => {
                buf.put_u8(CHANNEL_CONTROL);
                buf.put_u8(PTY_SUBFRAME_DATA);
                buf.put_slice(session_id.as_bytes());
                buf.put_u64_le(*seq);
                buf.put_slice(data);
            }
            WireFrame::ControlJson(msg) => {
                buf.put_u8(CHANNEL_CONTROL);
                buf.put_u8(CONTROL_SUBFRAME_JSON);
                let json = serde_json::to_vec(msg)?;
                buf.put_slice(&json);
            }
            WireFrame::FileChunk {
                transfer_id,
                offset,
                total_size,
                is_eof,
                is_upload,
                sha256,
                payload,
            } => {
                buf.put_u8(CHANNEL_FILE);
                buf.put_u8(FILE_SUBFRAME_CHUNK);
                buf.put_slice(transfer_id.as_bytes());
                buf.put_u64_le(*offset);
                buf.put_u64_le(*total_size);
                let flags = u8::from(*is_eof) | (u8::from(*is_upload) << 1);
                buf.put_u8(flags);
                buf.put_slice(sha256);
                buf.put_u32_le(u32::try_from(payload.len()).unwrap_or(u32::MAX));
                buf.put_slice(payload);
            }
            WireFrame::VideoFrame {
                seq,
                is_keyframe,
                pts_ms,
                payload,
            } => {
                buf.put_u8(CHANNEL_VIDEO);
                buf.put_u8(VIDEO_SUBFRAME_H264);
                buf.put_u32_le(*seq);
                buf.put_u8(u8::from(*is_keyframe));
                buf.put_u32_le(*pts_ms);
                buf.put_slice(payload);
            }
        }
        Ok(buf.freeze())
    }

    pub fn decode(raw: &[u8]) -> Result<Self, FrameDecodeError> {
        if raw.is_empty() {
            return Err(FrameDecodeError::TooShort {
                expected: 1,
                actual: 0,
            });
        }
        let ch = raw[0];
        let rest = &raw[1..];
        match ch {
            CHANNEL_INPUT => Ok(WireFrame::Input(InputEvent::decode_payload(rest)?)),
            CHANNEL_CONTROL => {
                if rest.is_empty() {
                    return Err(FrameDecodeError::TooShort {
                        expected: 2,
                        actual: 1,
                    });
                }
                let sub = rest[0];
                let payload = &rest[1..];
                match sub {
                    PTY_SUBFRAME_DATA => {
                        if payload.len() < 24 {
                            return Err(FrameDecodeError::TooShort {
                                expected: 26,
                                actual: raw.len(),
                            });
                        }
                        let mut id_bytes = [0u8; 16];
                        id_bytes.copy_from_slice(&payload[..16]);
                        let session_id = Uuid::from_bytes(id_bytes);
                        let mut seq_bytes = [0u8; 8];
                        seq_bytes.copy_from_slice(&payload[16..24]);
                        let seq = u64::from_le_bytes(seq_bytes);
                        Ok(WireFrame::PtyData {
                            session_id,
                            seq,
                            data: Bytes::copy_from_slice(&payload[24..]),
                        })
                    }
                    CONTROL_SUBFRAME_JSON => {
                        let msg: crate::ControlMessage = serde_json::from_slice(payload)?;
                        Ok(WireFrame::ControlJson(msg))
                    }
                    other => Err(FrameDecodeError::UnknownChannel(other)),
                }
            }
            CHANNEL_FILE => {
                // sub(1) + uuid(16) + offset(8) + total(8) + flags(1) + sha256(32) + len(4) = 70
                if rest.len() < 70 || rest[0] != FILE_SUBFRAME_CHUNK {
                    return Err(FrameDecodeError::TooShort {
                        expected: 71,
                        actual: raw.len(),
                    });
                }
                let mut cur = &rest[1..];
                let mut id_bytes = [0u8; 16];
                cur.copy_to_slice(&mut id_bytes);
                let transfer_id = Uuid::from_bytes(id_bytes);
                let offset = cur.get_u64_le();
                let total_size = cur.get_u64_le();
                let flags = cur.get_u8();
                let mut sha256 = [0u8; 32];
                cur.copy_to_slice(&mut sha256);
                let chunk_len = cur.get_u32_le() as usize;
                if cur.len() < chunk_len {
                    return Err(FrameDecodeError::TooShort {
                        expected: 71 + chunk_len,
                        actual: raw.len(),
                    });
                }
                Ok(WireFrame::FileChunk {
                    transfer_id,
                    offset,
                    total_size,
                    is_eof: (flags & 0x01) != 0,
                    is_upload: (flags & 0x02) != 0,
                    sha256,
                    payload: Bytes::copy_from_slice(&cur[..chunk_len]),
                })
            }
            CHANNEL_VIDEO => {
                if rest.len() < 10 || rest[0] != VIDEO_SUBFRAME_H264 {
                    return Err(FrameDecodeError::TooShort {
                        expected: 11,
                        actual: raw.len(),
                    });
                }
                let mut cur = &rest[1..];
                let seq = cur.get_u32_le();
                let is_keyframe = cur.get_u8() != 0;
                let pts_ms = cur.get_u32_le();
                Ok(WireFrame::VideoFrame {
                    seq,
                    is_keyframe,
                    pts_ms,
                    payload: Bytes::copy_from_slice(cur),
                })
            }
            other => Err(FrameDecodeError::UnknownChannel(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_compact_input_frames() {
        let ev = InputEvent {
            seq: 42,
            action: InputAction::MouseMoveRel { dx: -17, dy: 29 },
        };
        let encoded = WireFrame::Input(ev.clone()).encode().unwrap();
        assert_eq!(encoded.len(), 10); // 1 channel + 1 op + 4 seq + 2 dx + 2 dy
        let decoded = WireFrame::decode(&encoded).unwrap();
        assert_eq!(decoded, WireFrame::Input(ev));
    }

    #[test]
    fn roundtrip_file_chunk_binary() {
        let tid = Uuid::new_v4();
        let frame = WireFrame::FileChunk {
            transfer_id: tid,
            offset: 65536,
            total_size: 524_288_000,
            is_eof: false,
            is_upload: false,
            sha256: [0xAB; 32],
            payload: Bytes::from_static(b"chunk-data"),
        };
        let encoded = frame.encode().unwrap();
        let decoded = WireFrame::decode(&encoded).unwrap();
        assert_eq!(decoded, frame);
    }
}
