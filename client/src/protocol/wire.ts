// Zero-copy binary multiplexer matching crates/pd-protocol byte-for-byte

export const CHANNEL_INPUT = 0x01;
export const CHANNEL_CONTROL = 0x02;
export const CHANNEL_FILE = 0x03;
export const CHANNEL_VIDEO = 0x04;

export const PTY_SUBFRAME_DATA = 0x10;
export const CONTROL_SUBFRAME_JSON = 0x11;
export const FILE_SUBFRAME_CHUNK = 0x20;
export const VIDEO_SUBFRAME_H264 = 0x30;

export const MouseButton = {
  Left: 1,
  Right: 2,
  Middle: 3,
  Back: 4,
  Forward: 5,
} as const;
export type MouseButton = (typeof MouseButton)[keyof typeof MouseButton];

export const KeyMod = {
  CTRL: 1 << 0,
  ALT: 1 << 1,
  SHIFT: 1 << 2,
  SUPER: 1 << 3,
} as const;

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

export function uuidStringToBytes(uuid: string): Uint8Array {
  const hex = uuid.replace(/-/g, '');
  const out = new Uint8Array(16);
  for (let i = 0; i < 16; i++) {
    out[i] = parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

export function uuidBytesToString(bytes: Uint8Array): string {
  const hex: string[] = [];
  for (let i = 0; i < 16; i++) {
    hex.push(bytes[i].toString(16).padStart(2, '0'));
  }
  const h = hex.join('');
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}

export function encodeMouseMoveRel(seq: number, dx: number, dy: number, withChannel = true): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 9);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x01;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setInt16(offset + 5, Math.max(-32767, Math.min(32767, Math.round(dx))), true);
  view.setInt16(offset + 7, Math.max(-32767, Math.min(32767, Math.round(dy))), true);
  return buf;
}

export function encodeMouseMoveAbs(seq: number, xNorm: number, yNorm: number, withChannel = true): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 9);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x02;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setUint16(offset + 5, Math.max(0, Math.min(65535, Math.round(xNorm))), true);
  view.setUint16(offset + 7, Math.max(0, Math.min(65535, Math.round(yNorm))), true);
  return buf;
}

export function encodeMouseButton(seq: number, button: MouseButton, pressed: boolean, withChannel = true): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 7);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x03;
  view.setUint32(offset + 1, seq >>> 0, true);
  buf[offset + 5] = button;
  buf[offset + 6] = pressed ? 1 : 0;
  return buf;
}

export function encodeScroll(seq: number, dx: number, dy: number, withChannel = true): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 9);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x04;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setInt16(offset + 5, Math.max(-32767, Math.min(32767, Math.round(dx))), true);
  view.setInt16(offset + 7, Math.max(-32767, Math.min(32767, Math.round(dy))), true);
  return buf;
}

export function encodeKeyEvent(
  seq: number,
  code: number,
  pressed: boolean,
  modifiers: number,
  withChannel = true
): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 9);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x05;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setUint16(offset + 5, code & 0xffff, true);
  buf[offset + 7] = pressed ? 1 : 0;
  buf[offset + 8] = modifiers & 0xff;
  return buf;
}

export function encodeTextInput(seq: number, text: string, withChannel = true): Uint8Array {
  const raw = textEncoder.encode(text);
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 7 + raw.length);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x06;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setUint16(offset + 5, raw.length, true);
  buf.set(raw, offset + 7);
  return buf;
}

export function encodeInputPing(seq: number, clientTsUs: bigint, withChannel = true): Uint8Array {
  const offset = withChannel ? 1 : 0;
  const buf = new Uint8Array(offset + 13);
  const view = new DataView(buf.buffer);
  if (withChannel) buf[0] = CHANNEL_INPUT;
  buf[offset] = 0x07;
  view.setUint32(offset + 1, seq >>> 0, true);
  view.setBigUint64(offset + 5, clientTsUs, true);
  return buf;
}

export function encodeControlJson(msg: unknown, withChannel = true): Uint8Array {
  const jsonBytes = textEncoder.encode(JSON.stringify(msg));
  const offset = withChannel ? 2 : 1;
  const buf = new Uint8Array(offset + jsonBytes.length);
  if (withChannel) {
    buf[0] = CHANNEL_CONTROL;
    buf[1] = CONTROL_SUBFRAME_JSON;
  } else {
    buf[0] = CONTROL_SUBFRAME_JSON;
  }
  buf.set(jsonBytes, offset);
  return buf;
}

export function encodePtyData(
  sessionId: string,
  seq: bigint,
  payload: Uint8Array,
  withChannel = true
): Uint8Array {
  const offset = withChannel ? 2 : 1;
  const buf = new Uint8Array(offset + 24 + payload.length);
  const view = new DataView(buf.buffer);
  if (withChannel) {
    buf[0] = CHANNEL_CONTROL;
    buf[1] = PTY_SUBFRAME_DATA;
  } else {
    buf[0] = PTY_SUBFRAME_DATA;
  }
  buf.set(uuidStringToBytes(sessionId), offset);
  view.setBigUint64(offset + 16, seq, true);
  buf.set(payload, offset + 24);
  return buf;
}

export function encodeFileChunk(
  transferId: string,
  offsetBytes: bigint,
  totalSize: bigint,
  isEof: boolean,
  isUpload: boolean,
  sha256: Uint8Array,
  payload: Uint8Array,
  withChannel = true
): Uint8Array {
  const hdrBase = withChannel ? 2 : 1;
  const buf = new Uint8Array(hdrBase + 69 + payload.length);
  const view = new DataView(buf.buffer);
  if (withChannel) {
    buf[0] = CHANNEL_FILE;
    buf[1] = FILE_SUBFRAME_CHUNK;
  } else {
    buf[0] = FILE_SUBFRAME_CHUNK;
  }
  buf.set(uuidStringToBytes(transferId), hdrBase);
  view.setBigUint64(hdrBase + 16, offsetBytes, true);
  view.setBigUint64(hdrBase + 24, totalSize, true);
  buf[hdrBase + 32] = (isEof ? 1 : 0) | (isUpload ? 2 : 0);
  buf.set(sha256.subarray(0, 32), hdrBase + 33);
  view.setUint32(hdrBase + 65, payload.length, true);
  buf.set(payload, hdrBase + 69);
  return buf;
}

export type DecodedFrame =
  | { kind: 'pong'; seq: number; clientTsUs: bigint; hostDispatchUs: bigint }
  | { kind: 'control'; message: any }
  | { kind: 'pty'; sessionId: string; seq: bigint; data: Uint8Array }
  | {
      kind: 'fileChunk';
      transferId: string;
      offset: bigint;
      totalSize: bigint;
      isEof: boolean;
      isUpload: boolean;
      sha256: Uint8Array;
      payload: Uint8Array;
    }
  | { kind: 'video'; seq: number; isKeyframe: boolean; ptsMs: number; payload: Uint8Array };

export function decodeWireFrame(raw: Uint8Array, hasChannelPrefix = true, forcedChannel?: number): DecodedFrame | null {
  if (raw.length === 0) return null;
  const ch = hasChannelPrefix ? raw[0] : (forcedChannel ?? CHANNEL_CONTROL);
  const body = hasChannelPrefix ? raw.subarray(1) : raw;

  if (ch === CHANNEL_INPUT) {
    if (body.length < 5) return null;
    const op = body[0];
    const view = new DataView(body.buffer, body.byteOffset, body.byteLength);
    if (op === 0x08 && body.length >= 21) {
      return {
        kind: 'pong',
        seq: view.getUint32(1, true),
        clientTsUs: view.getBigUint64(5, true),
        hostDispatchUs: view.getBigUint64(13, true),
      };
    }
    return null;
  }

  if (ch === CHANNEL_CONTROL) {
    if (body.length < 1) return null;
    const sub = body[0];
    const payload = body.subarray(1);
    if (sub === CONTROL_SUBFRAME_JSON) {
      return { kind: 'control', message: JSON.parse(textDecoder.decode(payload)) };
    }
    if (sub === PTY_SUBFRAME_DATA && payload.length >= 24) {
      const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
      return {
        kind: 'pty',
        sessionId: uuidBytesToString(payload.subarray(0, 16)),
        seq: view.getBigUint64(16, true),
        data: payload.subarray(24),
      };
    }
    return null;
  }

  if (ch === CHANNEL_FILE) {
    if (body.length < 70 || body[0] !== FILE_SUBFRAME_CHUNK) return null;
    const view = new DataView(body.buffer, body.byteOffset, body.byteLength);
    const chunkLen = view.getUint32(66, true);
    if (body.length < 70 + chunkLen) return null;
    const flags = body[33];
    return {
      kind: 'fileChunk',
      transferId: uuidBytesToString(body.subarray(1, 17)),
      offset: view.getBigUint64(17, true),
      totalSize: view.getBigUint64(25, true),
      isEof: (flags & 0x01) !== 0,
      isUpload: (flags & 0x02) !== 0,
      sha256: body.subarray(34, 66),
      payload: body.subarray(70, 70 + chunkLen),
    };
  }

  if (ch === CHANNEL_VIDEO) {
    if (body.length < 10 || body[0] !== VIDEO_SUBFRAME_H264) return null;
    const view = new DataView(body.buffer, body.byteOffset, body.byteLength);
    return {
      kind: 'video',
      seq: view.getUint32(1, true),
      isKeyframe: body[5] !== 0,
      ptsMs: view.getUint32(6, true),
      payload: body.subarray(10),
    };
  }

  return null;
}

// Canonical Linux evdev keycodes for mobile virtual keyboard + hardware keyboard events
export const EVDEV = {
  ESC: 1,
  BACKSPACE: 14,
  TAB: 15,
  ENTER: 28,
  LEFTCTRL: 29,
  LEFTSHIFT: 42,
  LEFTALT: 56,
  SPACE: 57,
  F1: 59,
  F2: 60,
  F3: 61,
  F4: 62,
  F5: 63,
  F6: 64,
  F7: 65,
  F8: 66,
  F9: 67,
  F10: 68,
  F11: 87,
  F12: 88,
  HOME: 102,
  UP: 103,
  PAGEUP: 104,
  LEFT: 105,
  RIGHT: 106,
  END: 107,
  DOWN: 108,
  PAGEDOWN: 109,
  DELETE: 111,
  LEFTMETA: 125,
} as const;

const DOM_CODE_TO_EVDEV: Record<string, number> = {
  Escape: 1,
  Digit1: 2, Digit2: 3, Digit3: 4, Digit4: 5, Digit5: 6,
  Digit6: 7, Digit7: 8, Digit8: 9, Digit9: 10, Digit0: 11,
  Minus: 12, Equal: 13, Backspace: 14, Tab: 15,
  KeyQ: 16, KeyW: 17, KeyE: 18, KeyR: 19, KeyT: 20,
  KeyY: 21, KeyU: 22, KeyI: 23, KeyO: 24, KeyP: 25,
  BracketLeft: 26, BracketRight: 27, Enter: 28, ControlLeft: 29,
  KeyA: 30, KeyS: 31, KeyD: 32, KeyF: 33, KeyG: 34,
  KeyH: 35, KeyJ: 36, KeyK: 37, KeyL: 38, Semicolon: 39,
  Quote: 40, Backquote: 41, ShiftLeft: 42, Backslash: 43,
  KeyZ: 44, KeyX: 45, KeyC: 46, KeyV: 47, KeyB: 48,
  KeyN: 49, KeyM: 50, Comma: 51, Period: 52, Slash: 53,
  ShiftRight: 54, AltLeft: 56, Space: 57, CapsLock: 58,
  F1: 59, F2: 60, F3: 61, F4: 62, F5: 63, F6: 64,
  F7: 65, F8: 66, F9: 67, F10: 68, F11: 87, F12: 88,
  Home: 102, ArrowUp: 103, PageUp: 104, ArrowLeft: 105,
  ArrowRight: 106, End: 107, ArrowDown: 108, PageDown: 109,
  Insert: 110, Delete: 111, MetaLeft: 125, MetaRight: 126,
  ControlRight: 97, AltRight: 100,
};

export function domCodeToEvdev(code: string): number | null {
  return DOM_CODE_TO_EVDEV[code] ?? null;
}
