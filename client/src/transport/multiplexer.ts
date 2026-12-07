import { sha256 } from '@noble/hashes/sha256';
import {
  bytesToHex,
  type ClientIdentity,
  type PairedHostRecord,
  verifyAndSignChallenge,
} from '../crypto/identity';
import {
  CHANNEL_CONTROL,
  CHANNEL_FILE,
  CHANNEL_INPUT,
  decodeWireFrame,
  encodeControlJson,
  encodeFileChunk,
  encodeInputPing,
  encodeKeyEvent,
  encodeMouseButton,
  encodeMouseMoveAbs,
  encodeMouseMoveRel,
  encodePtyData,
  encodeScroll,
  encodeTextInput,
  type MouseButton,
} from '../protocol/wire';

export type ConnectionState =
  | 'disconnected'
  | 'connecting'
  | 'authenticating'
  | 'connected'
  | 'reconnecting'
  | 'rejected';

export interface HostCapabilities {
  sessionId: string;
  hostId: string;
  sessionType: string;
  inputBackend: string;
  videoBackend: string;
  screenWidth: number;
  screenHeight: number;
}

export interface TelemetrySnapshot {
  timestamp_ms: number;
  cpu_percent: number;
  ram_used_bytes: number;
  ram_total_bytes: number;
  disk_used_bytes: number;
  disk_total_bytes: number;
  temp_celsius: number | null;
  battery_percent: number | null;
  battery_charging: boolean | null;
  volume_percent: number | null;
  volume_muted: boolean | null;
  brightness_percent: number | null;
  wakelock_active: boolean;
  session_type: string;
  encoder_name: string;
  uptime_secs: number;
  keyboard_layout?: string | null;
}

export interface FileEntry {
  name: string;
  path: string;
  is_dir: boolean;
  is_symlink: boolean;
  size: number;
  mode: number;
  mode_str: string;
  modified_ms: number;
}

export interface AuditEventSummary {
  timestamp_ms: number;
  event_type: string;
  peer_ip: string;
  device_id: string | null;
  outcome: string;
  detail: string;
}

export interface DownloadProgress {
  transferId: string;
  fileName: string;
  remotePath: string;
  totalSize: number;
  receivedBytes: number;
  speedBps: number;
  done: boolean;
  verified: boolean | null;
  error?: string;
}

export interface UploadProgress {
  transferId: string;
  fileName: string;
  totalSize: number;
  sentBytes: number;
  done: boolean;
  verified: boolean | null;
  error?: string;
}

type PtyListener = (sessionId: string, data: Uint8Array, seq: bigint) => void;
type VideoFallbackListener = (seq: number, isKeyframe: boolean, ptsMs: number, payload: Uint8Array) => void;

export class PocketDeskTransport {
  private ws: WebSocket | null = null;
  private pc: RTCPeerConnection | null = null;
  private dcInput: RTCDataChannel | null = null;
  private dcControl: RTCDataChannel | null = null;
  private dcFiles: RTCDataChannel | null = null;

  private host: PairedHostRecord | null = null;
  private identity: ClientIdentity | null = null;
  private manualDisconnect = false;
  private reconnectAttempt = 0;
  private endpointIdx = 0;
  private reconnectTimer: number | null = null;
  private connectTimeoutTimer: number | null = null;
  private pingTimer: number | null = null;
  private lastInboundAt = 0;
  private seqCounter = 1;

  public state: ConnectionState = 'disconnected';
  public statusReason = '';
  public inputRttMs: number | null = null;
  public webrtcActive = false;
  public capabilities: HostCapabilities | null = null;
  public telemetry: TelemetrySnapshot | null = null;
  public remoteVideoStream: MediaStream | null = null;

  // Persistent session tracking for seamless Wi-Fi <-> 5G handover
  private ptySeqMap = new Map<string, bigint>();
  private activeDownloads = new Map<
    string,
    {
      fileName: string;
      remotePath: string;
      totalSize: number;
      chunks: Uint8Array[];
      received: number;
      startedAt: number;
      expectedSha256: string;
    }
  >();

  private stateListeners = new Set<() => void>();
  private ptyListeners = new Set<PtyListener>();
  private controlListeners = new Set<(msg: any) => void>();
  private downloadListeners = new Set<(d: DownloadProgress) => void>();
  private videoFallbackListeners = new Set<VideoFallbackListener>();

  public subscribeState(fn: () => void): () => void {
    this.stateListeners.add(fn);
    return () => this.stateListeners.delete(fn);
  }

  public subscribePty(fn: PtyListener): () => void {
    this.ptyListeners.add(fn);
    return () => this.ptyListeners.delete(fn);
  }

  public subscribeControl(fn: (msg: any) => void): () => void {
    this.controlListeners.add(fn);
    return () => this.controlListeners.delete(fn);
  }

  public subscribeDownloads(fn: (d: DownloadProgress) => void): () => void {
    this.downloadListeners.add(fn);
    return () => this.downloadListeners.delete(fn);
  }

  public subscribeVideoFallback(fn: VideoFallbackListener): () => void {
    this.videoFallbackListeners.add(fn);
    return () => this.videoFallbackListeners.delete(fn);
  }

  private emitState() {
    this.stateListeners.forEach((fn) => fn());
  }

  public connect(host: PairedHostRecord, identity: ClientIdentity) {
    this.host = host;
    this.identity = identity;
    this.manualDisconnect = false;
    this.reconnectAttempt = 0;
    this.endpointIdx = 0;
    this.openSocket();
  }

  public triggerHandoverReconnect() {
    if (!this.host || !this.identity || this.manualDisconnect || this.state === 'rejected') {
      return;
    }
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.reconnectAttempt = 0;
    this.openSocket();
  }

  public disconnect() {
    this.manualDisconnect = true;
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    this.cleanupConnection();
    this.state = 'disconnected';
    this.statusReason = 'Disconnected by user';
    this.emitState();
  }

  private cleanupConnection() {
    if (this.pingTimer !== null) {
      window.clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    if (this.connectTimeoutTimer !== null) {
      window.clearTimeout(this.connectTimeoutTimer);
      this.connectTimeoutTimer = null;
    }
    this.dcInput?.close();
    this.dcControl?.close();
    this.dcFiles?.close();
    this.pc?.close();
    this.dcInput = null;
    this.dcControl = null;
    this.dcFiles = null;
    this.pc = null;
    this.webrtcActive = false;
    this.remoteVideoStream = null;
    if (this.ws) {
      this.ws.onclose = null;
      this.ws.close();
      this.ws = null;
    }
  }

  private getCandidateEndpoints(): string[] {
    if (!this.host) return [];
    const list = [this.host.endpoint, ...(this.host.endpoints ?? [])].filter(Boolean);
    const origin = typeof window !== 'undefined' ? window.location.origin : '';
    if (origin && list.includes(origin)) {
      return Array.from(new Set([origin, ...list]));
    }
    return Array.from(new Set(list));
  }

  private openSocket() {
    if (!this.host || !this.identity) return;
    this.cleanupConnection();
    const candidates = this.getCandidateEndpoints();
    const activeEndpoint = candidates[this.endpointIdx % Math.max(1, candidates.length)] ?? this.host.endpoint;

    this.state = this.reconnectAttempt > 0 ? 'reconnecting' : 'connecting';
    this.statusReason =
      this.reconnectAttempt > 0
        ? `Handover reconnect #${this.reconnectAttempt} (${new URL(activeEndpoint).host})...`
        : 'Establishing TLS 1.3 tunnel...';
    this.emitState();

    const wsUrl = this.buildWsUrl(activeEndpoint);
    const ws = new WebSocket(wsUrl);
    ws.binaryType = 'arraybuffer';
    this.ws = ws;
    this.lastInboundAt = performance.now();

    // Fast failover if endpoint hangs (e.g., private LAN IP unreachable on LTE)
    this.connectTimeoutTimer = window.setTimeout(() => {
      if (this.ws === ws && (ws.readyState === WebSocket.CONNECTING || this.state === 'authenticating')) {
        ws.close();
      }
    }, 4000);

    ws.onopen = () => {
      this.lastInboundAt = performance.now();
      this.state = 'authenticating';
      this.statusReason = 'Mutual Ed25519 challenge-response...';
      this.emitState();
    };

    ws.onmessage = (ev) => {
      this.lastInboundAt = performance.now();
      if (this.connectTimeoutTimer !== null && this.state === 'connected') {
        window.clearTimeout(this.connectTimeoutTimer);
        this.connectTimeoutTimer = null;
      }
      if (ev.data instanceof ArrayBuffer) {
        const frame = decodeWireFrame(new Uint8Array(ev.data), true);
        if (frame) this.handleDecodedFrame(frame);
      }
    };

    ws.onerror = () => {
      // onclose handles backoff reconnect & endpoint rotation
    };

    ws.onclose = () => {
      if (this.manualDisconnect || this.state === 'rejected') return;
      if (candidates.length > 1) {
        this.endpointIdx = (this.endpointIdx + 1) % candidates.length;
      }
      this.scheduleReconnect();
    };
  }

  private buildWsUrl(endpoint: string): string {
    const u = new URL(endpoint);
    u.protocol = u.protocol === 'http:' ? 'ws:' : 'wss:';
    u.pathname = '/ws';
    return u.toString();
  }

  private scheduleReconnect() {
    if (this.reconnectTimer !== null) return;
    const baseMs = Math.min(15000, 500 * Math.pow(2, this.reconnectAttempt));
    const jitter = Math.floor(Math.random() * 350);
    const delay = baseMs + jitter;
    this.reconnectAttempt += 1;
    this.state = 'reconnecting';
    this.statusReason = `Link interrupted — reconnecting in ${(delay / 1000).toFixed(1)}s`;
    this.emitState();
    this.reconnectTimer = window.setTimeout(() => {
      this.reconnectTimer = null;
      this.openSocket();
    }, delay);
  }

  private handleDecodedFrame(frame: NonNullable<ReturnType<typeof decodeWireFrame>>) {
    if (frame.kind === 'pong') {
      const nowUs = BigInt(Math.round(performance.now() * 1000));
      const rttUs = Number(nowUs - frame.clientTsUs);
      if (rttUs >= 0 && rttUs < 10_000_000) {
        this.inputRttMs = Math.max(0.1, Number((rttUs / 1000).toFixed(1)));
        this.emitState();
      }
      return;
    }

    if (frame.kind === 'pty') {
      this.ptySeqMap.set(frame.sessionId, frame.seq);
      this.ptyListeners.forEach((fn) => fn(frame.sessionId, frame.data, frame.seq));
      return;
    }

    if (frame.kind === 'video') {
      this.videoFallbackListeners.forEach((fn) =>
        fn(frame.seq, frame.isKeyframe, frame.ptsMs, frame.payload)
      );
      return;
    }

    if (frame.kind === 'fileChunk') {
      this.handleIncomingFileChunk(frame);
      return;
    }

    if (frame.kind === 'control') {
      this.handleControlMessage(frame.message);
    }
  }

  private handleControlMessage(msg: any) {
    if (!msg || !msg.type) return;
    switch (msg.type) {
      case 'AuthChallenge': {
        if (!this.host || !this.identity) return;
        try {
          const clientSig = verifyAndSignChallenge(msg.data, this.host, this.identity);
          this.sendControlRaw({
            type: 'AuthResponse',
            data: {
              device_id: this.identity.deviceId,
              client_ed25519_pub: this.identity.ed25519PubB64,
              client_sig: clientSig,
            },
          });
        } catch (err: any) {
          this.state = 'rejected';
          this.statusReason = err?.message || 'Host identity verification failed';
          this.emitState();
          this.ws?.close();
        }
        break;
      }
      case 'AuthAck': {
        this.reconnectAttempt = 0;
        this.state = 'connected';
        this.statusReason = 'Zero-Trust session verified';
        this.capabilities = {
          sessionId: msg.data.session_id,
          hostId: msg.data.host_id,
          sessionType: msg.data.session_type,
          inputBackend: msg.data.input_backend,
          videoBackend: msg.data.video_backend,
          screenWidth: msg.data.screen_width,
          screenHeight: msg.data.screen_height,
        };
        this.startInputPingLoop();
        this.initWebRtc();
        this.reattachPersistentSessions();
        this.emitState();
        break;
      }
      case 'AuthReject': {
        this.state = 'rejected';
        this.statusReason = msg.data.reason || 'Authentication rejected';
        this.emitState();
        break;
      }
      case 'Telemetry': {
        this.telemetry = msg.data;
        this.emitState();
        break;
      }
      case 'Rtc': {
        this.handleRtcSignal(msg.data);
        break;
      }
      case 'FsRes': {
        this.handleFsControl(msg.data);
        break;
      }
      default:
        break;
    }
    this.controlListeners.forEach((fn) => fn(msg));
  }

  private startInputPingLoop() {
    if (this.pingTimer !== null) window.clearInterval(this.pingTimer);
    this.lastInboundAt = performance.now();
    this.pingTimer = window.setInterval(() => {
      if (this.state !== 'connected') return;
      // Dead-link watchdog: if Wi-Fi dropped silently without TCP FIN, force fast LTE handover
      if (performance.now() - this.lastInboundAt > 4500) {
        this.ws?.close();
        return;
      }
      const seq = this.nextSeq();
      const nowUs = BigInt(Math.round(performance.now() * 1000));
      this.sendInputFrame(
        encodeInputPing(seq, nowUs, false),
        encodeInputPing(seq, nowUs, true)
      );
    }, 1000);
  }

  private reattachPersistentSessions() {
    for (const [sessionId, lastSeq] of this.ptySeqMap.entries()) {
      this.sendControl({
        type: 'PtyReq',
        data: { Attach: { session_id: sessionId, last_seq: Number(lastSeq), cols: 80, rows: 24 } },
      });
    }
    for (const [transferId, dl] of this.activeDownloads.entries()) {
      this.sendControl({
        type: 'FsReq',
        data: {
          StartDownload: {
            transfer_id: transferId,
            path: dl.remotePath,
            offset: dl.received,
            chunk_size: 65536,
          },
        },
      });
    }
  }

  private initWebRtc() {
    if (typeof RTCPeerConnection === 'undefined') return;
    try {
      const pc = new RTCPeerConnection({
        iceServers: [{ urls: 'stun:stun.l.google.com:19302' }],
      });
      this.pc = pc;

      pc.ontrack = (ev) => {
        const stream = ev.streams?.[0] ?? new MediaStream([ev.track]);
        this.remoteVideoStream = stream;
        this.emitState();
      };

      pc.ondatachannel = (ev) => {
        const ch = ev.channel;
        ch.binaryType = 'arraybuffer';
        this.wireDataChannel(ch);
      };

      pc.onicecandidate = (ev) => {
        if (ev.candidate) {
          this.sendControl({
            type: 'Rtc',
            data: {
              IceCandidate: {
                candidate: ev.candidate.candidate,
                mid: ev.candidate.sdpMid ?? null,
              },
            },
          });
        }
      };

      pc.onconnectionstatechange = () => {
        const st = pc.connectionState;
        this.webrtcActive = st === 'connected';
        if (st === 'failed' || st === 'closed' || st === 'disconnected') {
          this.remoteVideoStream = null;
        }
        this.emitState();
      };

      pc.oniceconnectionstatechange = () => {
        if (pc.iceConnectionState === 'failed' || pc.iceConnectionState === 'closed') {
          this.webrtcActive = false;
          this.remoteVideoStream = null;
          this.emitState();
        }
      };

      // Request WebRTC SDP Offer from host agent
      this.sendControl({
        type: 'Rtc',
        data: { RequestOffer: { width: 1280, height: 720, fps: 30, bitrate_kbps: 2500 } },
      });
    } catch {
      // Fallback to TLS WebSocket multiplexing transparently
    }
  }

  private wireDataChannel(ch: RTCDataChannel) {
    if (ch.label === 'pd-input') {
      ch.onopen = () => {
        this.dcInput = ch;
        this.webrtcActive = true;
        this.emitState();
      };
      ch.onclose = () => {
        if (this.dcInput === ch) this.dcInput = null;
      };
      ch.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          const frame = decodeWireFrame(new Uint8Array(ev.data), false, CHANNEL_INPUT);
          if (frame) this.handleDecodedFrame(frame);
        }
      };
    } else if (ch.label === 'pd-control') {
      ch.onopen = () => {
        this.dcControl = ch;
      };
      ch.onclose = () => {
        if (this.dcControl === ch) this.dcControl = null;
      };
      ch.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          const frame = decodeWireFrame(new Uint8Array(ev.data), false, CHANNEL_CONTROL);
          if (frame) this.handleDecodedFrame(frame);
        }
      };
    } else if (ch.label === 'pd-files') {
      ch.onopen = () => {
        this.dcFiles = ch;
      };
      ch.onclose = () => {
        if (this.dcFiles === ch) this.dcFiles = null;
      };
      ch.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          const frame = decodeWireFrame(new Uint8Array(ev.data), false, CHANNEL_FILE);
          if (frame) this.handleDecodedFrame(frame);
        }
      };
    }
  }

  private async handleRtcSignal(sig: any) {
    if (!this.pc) return;
    if (sig.Offer?.sdp) {
      await this.pc.setRemoteDescription({ type: 'offer', sdp: sig.Offer.sdp });
      const ans = await this.pc.createAnswer();
      await this.pc.setLocalDescription(ans);
      this.sendControl({ type: 'Rtc', data: { Answer: { sdp: ans.sdp ?? '' } } });
    } else if (sig.IceCandidate?.candidate) {
      try {
        await this.pc.addIceCandidate({
          candidate: sig.IceCandidate.candidate,
          sdpMid: sig.IceCandidate.mid ?? undefined,
        });
      } catch {
        // Ignore stale ICE candidate
      }
    }
  }

  private nextSeq(): number {
    this.seqCounter = (this.seqCounter + 1) >>> 0;
    return this.seqCounter;
  }

  // P0 Unordered/Low-Latency Input Path
  private sendInputFrame(dcBytes: Uint8Array, wsBytes: Uint8Array) {
    if (this.dcInput && this.dcInput.readyState === 'open') {
      this.dcInput.send(dcBytes as Uint8Array<ArrayBuffer>);
    } else if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(wsBytes);
    }
  }

  public sendMouseRel(dx: number, dy: number) {
    if (dx === 0 && dy === 0) return;
    const seq = this.nextSeq();
    this.sendInputFrame(
      encodeMouseMoveRel(seq, dx, dy, false),
      encodeMouseMoveRel(seq, dx, dy, true)
    );
  }

  public sendMouseAbs(xNorm: number, yNorm: number) {
    const seq = this.nextSeq();
    this.sendInputFrame(
      encodeMouseMoveAbs(seq, xNorm, yNorm, false),
      encodeMouseMoveAbs(seq, xNorm, yNorm, true)
    );
  }

  public sendMouseButton(button: MouseButton, pressed: boolean) {
    const seq = this.nextSeq();
    this.sendInputFrame(
      encodeMouseButton(seq, button, pressed, false),
      encodeMouseButton(seq, button, pressed, true)
    );
  }

  public sendScroll(dx: number, dy: number) {
    if (dx === 0 && dy === 0) return;
    const seq = this.nextSeq();
    this.sendInputFrame(encodeScroll(seq, dx, dy, false), encodeScroll(seq, dx, dy, true));
  }

  public sendKey(evdevCode: number, pressed: boolean, modifiers: number) {
    const seq = this.nextSeq();
    this.sendInputFrame(
      encodeKeyEvent(seq, evdevCode, pressed, modifiers, false),
      encodeKeyEvent(seq, evdevCode, pressed, modifiers, true)
    );
  }

  public sendText(text: string) {
    if (!text) return;
    const seq = this.nextSeq();
    this.sendInputFrame(encodeTextInput(seq, text, false), encodeTextInput(seq, text, true));
  }

  // P1/P2 Reliable Control & PTY Path
  private sendControlRaw(msg: unknown) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(encodeControlJson(msg, true));
    }
  }

  public sendControl(msg: unknown) {
    if (this.dcControl && this.dcControl.readyState === 'open') {
      this.dcControl.send(encodeControlJson(msg, false) as Uint8Array<ArrayBuffer>);
    } else {
      this.sendControlRaw(msg);
    }
  }

  public sendPtyInput(sessionId: string, bytes: Uint8Array) {
    const next = (this.ptySeqMap.get(sessionId) ?? 0n) + 1n;
    if (this.dcControl && this.dcControl.readyState === 'open') {
      this.dcControl.send(encodePtyData(sessionId, next, bytes, false) as Uint8Array<ArrayBuffer>);
    } else if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(encodePtyData(sessionId, next, bytes, true));
    }
  }

  public registerPtySession(sessionId: string) {
    if (!this.ptySeqMap.has(sessionId)) {
      this.ptySeqMap.set(sessionId, 0n);
    }
  }

  public unregisterPtySession(sessionId: string) {
    this.ptySeqMap.delete(sessionId);
  }

  // P3 Non-Blocking Chunked File Transfer
  public startFileDownload(remotePath: string, fileName: string) {
    const transferId = crypto.randomUUID();
    this.activeDownloads.set(transferId, {
      fileName,
      remotePath,
      totalSize: 0,
      chunks: [],
      received: 0,
      startedAt: performance.now(),
      expectedSha256: '',
    });
    this.sendControl({
      type: 'FsReq',
      data: {
        StartDownload: {
          transfer_id: transferId,
          path: remotePath,
          offset: 0,
          chunk_size: 65536,
        },
      },
    });
    return transferId;
  }

  private handleFsControl(res: any) {
    if (res.DownloadReady) {
      const { transfer_id, total_size, file_sha256 } = res.DownloadReady;
      const dl = this.activeDownloads.get(transfer_id);
      if (dl) {
        dl.totalSize = total_size;
        dl.expectedSha256 = file_sha256;
      }
    } else if (res.TransferDone) {
      const { transfer_id, verified } = res.TransferDone;
      const dl = this.activeDownloads.get(transfer_id);
      if (dl) {
        const blob = new Blob(dl.chunks as BlobPart[]);
        const url = URL.createObjectURL(blob);
        const a = document.createElement('a');
        a.href = url;
        a.download = dl.fileName;
        a.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 5000);
        this.downloadListeners.forEach((fn) =>
          fn({
            transferId: transfer_id,
            fileName: dl.fileName,
            remotePath: dl.remotePath,
            totalSize: dl.totalSize,
            receivedBytes: dl.received,
            speedBps: 0,
            done: true,
            verified,
          })
        );
        this.activeDownloads.delete(transfer_id);
      }
    }
  }

  private handleIncomingFileChunk(
    chunk: Extract<NonNullable<ReturnType<typeof decodeWireFrame>>, { kind: 'fileChunk' }>
  ) {
    const dl = this.activeDownloads.get(chunk.transferId);
    if (!dl) return;
    if (chunk.payload.length > 0) {
      dl.chunks.push(chunk.payload);
      dl.received += chunk.payload.length;
    }
    dl.totalSize = Number(chunk.totalSize);
    const elapsedSec = Math.max(0.05, (performance.now() - dl.startedAt) / 1000);
    const speedBps = dl.received / elapsedSec;
    this.downloadListeners.forEach((fn) =>
      fn({
        transferId: chunk.transferId,
        fileName: dl.fileName,
        remotePath: dl.remotePath,
        totalSize: dl.totalSize,
        receivedBytes: dl.received,
        speedBps,
        done: false,
        verified: null,
      })
    );
  }

  public async uploadFileChunked(
    file: File,
    remoteDestPath: string,
    onProgress: (p: UploadProgress) => void
  ): Promise<void> {
    const transferId = crypto.randomUUID();
    const fileBuf = new Uint8Array(await file.arrayBuffer());
    const fullHash = bytesToHex(sha256(fileBuf));

    await new Promise<void>((resolve, reject) => {
      const off = this.subscribeControl((msg) => {
        if (msg.type === 'FsRes' && msg.data?.UploadReady?.transfer_id === transferId) {
          off();
          resolve();
        } else if (msg.type === 'FsRes' && msg.data?.Error) {
          off();
          reject(new Error(msg.data.Error.message));
        }
      });
      this.sendControl({
        type: 'FsReq',
        data: {
          StartUpload: {
            transfer_id: transferId,
            path: remoteDestPath,
            total_size: fileBuf.length,
            offset: 0,
            expected_sha256: fullHash,
          },
        },
      });
    });

    const CHUNK = 65536;
    let offset = 0;
    while (offset < fileBuf.length || (fileBuf.length === 0 && offset === 0)) {
      const slice = fileBuf.subarray(offset, offset + CHUNK);
      const isEof = offset + slice.length >= fileBuf.length;
      const chunkHash = sha256(slice);

      // Yield if bufferedAmount is high so P0 input & video never stall
      const targetSocket =
        this.dcFiles && this.dcFiles.readyState === 'open' ? this.dcFiles : this.ws;
      while (targetSocket && targetSocket.bufferedAmount > 262_144) {
        await new Promise((r) => setTimeout(r, 8));
      }

      if (this.dcFiles && this.dcFiles.readyState === 'open') {
        this.dcFiles.send(
          encodeFileChunk(
            transferId,
            BigInt(offset),
            BigInt(fileBuf.length),
            isEof,
            true,
            chunkHash,
            slice,
            false
          ) as Uint8Array<ArrayBuffer>
        );
      } else if (this.ws && this.ws.readyState === WebSocket.OPEN) {
        this.ws.send(
          encodeFileChunk(
            transferId,
            BigInt(offset),
            BigInt(fileBuf.length),
            isEof,
            true,
            chunkHash,
            slice,
            true
          )
        );
      } else {
        throw new Error('Transport disconnected during upload');
      }

      offset += slice.length;
      onProgress({
        transferId,
        fileName: file.name,
        totalSize: fileBuf.length,
        sentBytes: offset,
        done: isEof,
        verified: null,
      });

      if (fileBuf.length === 0) break;
      // Yield macro-task slice every 4 chunks so touch input events fire immediately
      if ((offset / CHUNK) % 4 === 0) {
        await new Promise((r) => setTimeout(r, 0));
      }
    }
  }
}
