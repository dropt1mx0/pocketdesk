import React, { useEffect, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import {
  Globe,
  Hand,
  Keyboard,
  Maximize,
  Maximize2,
  Minimize,
  MousePointer,
  RotateCcw,
  SlidersHorizontal,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { EVDEV, KeyMod, MouseButton, domCodeToEvdev } from '../protocol/wire';
import type { PocketDeskTransport } from '../transport/multiplexer';

interface Props {
  transport: PocketDeskTransport;
  connected: boolean;
}

function extractH264CodecFromAnnexB(annexb: Uint8Array): string {
  for (let i = 0; i + 4 < annexb.length; i++) {
    const is4 =
      annexb[i] === 0 && annexb[i + 1] === 0 && annexb[i + 2] === 0 && annexb[i + 3] === 1;
    const is3 = !is4 && annexb[i] === 0 && annexb[i + 1] === 0 && annexb[i + 2] === 1;
    if (!is4 && !is3) continue;
    const hdrIdx = is4 ? i + 4 : i + 3;
    if (hdrIdx + 3 < annexb.length && (annexb[hdrIdx] & 0x1f) === 7) {
      const p = annexb[hdrIdx + 1].toString(16).padStart(2, '0');
      const c = annexb[hdrIdx + 2].toString(16).padStart(2, '0');
      const l = annexb[hdrIdx + 3].toString(16).padStart(2, '0');
      return `avc1.${p}${c}${l}`;
    }
  }
  return 'avc1.42E01E';
}

export const RemoteDesktopView: React.FC<Props> = ({ transport, connected }) => {
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const softInputRef = useRef<HTMLInputElement | null>(null);
  const composingRef = useRef(false);
  const prevDraftRef = useRef('');
  const tapPrintIdRef = useRef(1);
  const tapPrintTimerRef = useRef<number | null>(null);
  const [mode, setMode] = useState<'touch' | 'trackpad'>('touch');
  const [showKeyboard, setShowKeyboard] = useState(false);
  const [showFKeys, setShowFKeys] = useState(false);
  const [sensitivity, setSensitivity] = useState(1.4);
  const [dragLock, setDragLock] = useState(false);
  const [mods, setMods] = useState(0);
  const [textDraft, setTextDraft] = useState('');
  const [hasWebCodecsFrames, setHasWebCodecsFrames] = useState(false);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const [fullscreen, setFullscreen] = useState(false);
  const [panMode, setPanMode] = useState(false);

  // Brief tap-print ripple shown after touching the screen
  const [tapPrint, setTapPrint] = useState<{
    id: number;
    x: number;
    y: number;
    kind: 'left' | 'right' | 'drag';
  } | null>(null);

  const showTapPrint = (x: number, y: number, kind: 'left' | 'right' | 'drag' = 'left') => {
    if (tapPrintTimerRef.current !== null) {
      window.clearTimeout(tapPrintTimerRef.current);
    }
    const id = ++tapPrintIdRef.current;
    setTapPrint({ id, x, y, kind });
    tapPrintTimerRef.current = window.setTimeout(() => {
      setTapPrint((curr) => (curr?.id === id ? null : curr));
    }, 320);
  };

  // Direct Touch multi-pointer gesture state (tap, long-press RMB, drag, pinch-zoom, 2F scroll/pan, 2F tap RMB)
  const touchGestureRef = useRef<{
    pointers: Map<number, { x: number; y: number }>;
    startPos: { x: number; y: number } | null;
    lastSinglePos: { x: number; y: number } | null;
    startTime: number;
    lastTapAt: number;
    moved: boolean;
    hadMultiTouch: boolean;
    twoFingerStartTime: number;
    twoFingerMoved: boolean;
    longPressTimer: number | null;
    longPressed: boolean;
    draggingButton: boolean;
    lastPinchDist: number | null;
    lastMid: { x: number; y: number } | null;
    scrollAccumX: number;
    scrollAccumY: number;
  }>({
    pointers: new Map(),
    startPos: null,
    lastSinglePos: null,
    startTime: 0,
    lastTapAt: 0,
    moved: false,
    hadMultiTouch: false,
    twoFingerStartTime: 0,
    twoFingerMoved: false,
    longPressTimer: null,
    longPressed: false,
    draggingButton: false,
    lastPinchDist: null,
    lastMid: null,
    scrollAccumX: 0,
    scrollAccumY: 0,
  });

  // Trackpad gesture state
  const gestureRef = useRef<{
    activePointers: Map<number, { x: number; y: number }>;
    startTime: number;
    moved: boolean;
    lastTapAt: number;
    dragging: boolean;
    scrollAccumX: number;
    scrollAccumY: number;
  }>({
    activePointers: new Map(),
    startTime: 0,
    moved: false,
    lastTapAt: 0,
    dragging: false,
    scrollAccumX: 0,
    scrollAccumY: 0,
  });

  // Attach WebRTC MediaStream when available
  useEffect(() => {
    const v = videoRef.current;
    if (!v) return;
    if (transport.remoteVideoStream) {
      v.srcObject = transport.remoteVideoStream;
      v.play().catch(() => undefined);
    } else {
      v.srcObject = null;
    }
    if (!connected) {
      setHasWebCodecsFrames(false);
    }
  }, [transport.remoteVideoStream, connected]);

  // WebCodecs H.264 fallback decoder when UDP WebRTC is blocked
  useEffect(() => {
    if (typeof (window as any).VideoDecoder === 'undefined') return;
    let decoder: any = null;
    let configured = false;
    const unsub = transport.subscribeVideoFallback((_seq, isKeyframe, ptsMs, payload) => {
      if (transport.remoteVideoStream) return;
      try {
        if (!decoder) {
          const VideoDecoderCtor = (window as any).VideoDecoder;
          decoder = new VideoDecoderCtor({
            output: (frame: any) => {
              const canvas = canvasRef.current;
              if (canvas) {
                if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
                  canvas.width = frame.displayWidth;
                  canvas.height = frame.displayHeight;
                }
                const ctx = canvas.getContext('2d');
                ctx?.drawImage(frame, 0, 0);
                setHasWebCodecsFrames(true);
              }
              frame.close();
            },
            error: () => {
              configured = false;
            },
          });
        }
        if (!configured && isKeyframe) {
          const codec = extractH264CodecFromAnnexB(payload);
          decoder.configure({ codec, optimizeForLatency: true });
          configured = true;
        }
        if (configured) {
          const EncodedVideoChunkCtor = (window as any).EncodedVideoChunk;
          decoder.decode(
            new EncodedVideoChunkCtor({
              type: isKeyframe ? 'key' : 'delta',
              timestamp: ptsMs * 1000,
              data: payload,
            })
          );
        }
      } catch {
        // Ignore partial NAL units until next IDR keyframe
      }
    });
    return () => {
      unsub();
      try {
        decoder?.close();
      } catch {
        // ignore
      }
    };
  }, [transport]);

  const toggleMod = (bit: number) => {
    setMods((prev) => prev ^ bit);
  };

  const switchHostLayout = () => {
    transport.sendControl({ type: 'Sys', data: 'SwitchLayout' });
    window.setTimeout(() => {
      transport.sendControl({ type: 'Sys', data: 'GetTelemetry' });
    }, 150);
  };

  const hostLayoutLabel = transport.telemetry?.keyboard_layout || 'Lang';

  const sendEvdevTap = (code: number) => {
    transport.sendKey(code, true, mods);
    window.setTimeout(() => {
      transport.sendKey(code, false, 0);
      if (mods !== 0) setMods(0);
    }, 18);
  };

  const handleTrackpadPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    const g = gestureRef.current;
    g.activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (g.activePointers.size === 1) {
      g.startTime = performance.now();
      g.moved = false;
      if (g.startTime - g.lastTapAt < 260) {
        // Double-tap-and-hold starts drag-and-drop
        g.dragging = true;
        transport.sendMouseButton(MouseButton.Left, true);
      }
    }
  };

  const handleTrackpadPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const g = gestureRef.current;
    const prev = g.activePointers.get(e.pointerId);
    if (!prev) return;

    const rawDx = e.clientX - prev.x;
    const rawDy = e.clientY - prev.y;
    g.activePointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    if (Math.hypot(rawDx, rawDy) > 1.2) {
      g.moved = true;
    }

    if (g.activePointers.size === 1) {
      // Non-linear velocity acceleration for one-handed phone trackpad precision + speed
      const speed = Math.hypot(rawDx, rawDy);
      const gain = sensitivity * (1 + Math.min(1.6, speed * 0.04));
      const dx = Math.round(rawDx * gain);
      const dy = Math.round(rawDy * gain);
      if (dx !== 0 || dy !== 0) {
        transport.sendMouseRel(dx, dy);
      }
    } else if (g.activePointers.size === 2) {
      // Two-finger smooth scroll
      g.scrollAccumX += rawDx * 0.15;
      g.scrollAccumY += rawDy * 0.15;
      const sx = Math.trunc(g.scrollAccumX);
      const sy = Math.trunc(g.scrollAccumY);
      if (sx !== 0 || sy !== 0) {
        g.scrollAccumX -= sx;
        g.scrollAccumY -= sy;
        transport.sendScroll(sx, sy);
      }
    }
  };

  const handleTrackpadPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const g = gestureRef.current;
    const countBefore = g.activePointers.size;
    g.activePointers.delete(e.pointerId);

    const elapsed = performance.now() - g.startTime;
    if (g.dragging && g.activePointers.size === 0) {
      g.dragging = false;
      transport.sendMouseButton(MouseButton.Left, false);
      return;
    }

    if (!g.moved && elapsed < 260) {
      if (countBefore === 2) {
        // Two-finger tap = Right Click
        transport.sendMouseButton(MouseButton.Right, true);
        window.setTimeout(() => transport.sendMouseButton(MouseButton.Right, false), 20);
      } else if (countBefore === 1) {
        g.lastTapAt = performance.now();
        transport.sendMouseButton(MouseButton.Left, true);
        window.setTimeout(() => transport.sendMouseButton(MouseButton.Left, false), 20);
      }
    }
  };

  const clampPan = (nx: number, ny: number, z: number) => {
    const el = viewportRef.current;
    if (!el || z <= 1) return { x: 0, y: 0 };
    const maxX = (el.clientWidth * (z - 1)) / 2;
    const maxY = (el.clientHeight * (z - 1)) / 2;
    return {
      x: Math.max(-maxX, Math.min(maxX, nx)),
      y: Math.max(-maxY, Math.min(maxY, ny)),
    };
  };

  // Map a client (x, y) on the screen viewport onto normalized 0..1 coordinates of the actual rendered video frame
  const mapClientToVideoPct = (clientX: number, clientY: number): { xPct: number; yPct: number } => {
    const el = viewportRef.current;
    if (!el) return { xPct: 0.5, yPct: 0.5 };
    const rect = el.getBoundingClientRect();

    // Invert CSS `translate(pan.x, pan.y) scale(zoom)` with `transform-origin: center`
    const cx = rect.width / 2;
    const cy = rect.height / 2;
    const localX = (clientX - rect.left - cx - pan.x) / zoom + cx;
    const localY = (clientY - rect.top - cy - pan.y) / zoom + cy;

    // Determine source aspect ratio (actual video > canvas > host capabilities > 16:9)
    const v = videoRef.current;
    const c = canvasRef.current;
    let srcW = transport.capabilities?.screenWidth || 16;
    let srcH = transport.capabilities?.screenHeight || 9;
    if (v && v.videoWidth > 0 && v.videoHeight > 0) {
      srcW = v.videoWidth;
      srcH = v.videoHeight;
    } else if (c && c.width > 0 && c.height > 0 && hasWebCodecsFrames) {
      srcW = c.width;
      srcH = c.height;
    }

    const containerAspect = rect.width / Math.max(1, rect.height);
    const srcAspect = srcW / Math.max(1, srcH);

    let renderW = rect.width;
    let renderH = rect.height;
    let offsetX = 0;
    let offsetY = 0;
    if (containerAspect > srcAspect) {
      renderW = rect.height * srcAspect;
      offsetX = (rect.width - renderW) / 2;
    } else {
      renderH = rect.width / srcAspect;
      offsetY = (rect.height - renderH) / 2;
    }

    const xPct = Math.max(0, Math.min(1, (localX - offsetX) / Math.max(1, renderW)));
    const yPct = Math.max(0, Math.min(1, (localY - offsetY) / Math.max(1, renderH)));
    return { xPct, yPct };
  };

  const applyZoom = (nextZoom: number) => {
    const clamped = Math.max(1, Math.min(3.5, Number(nextZoom.toFixed(2))));
    setZoom(clamped);
    if (clamped <= 1.01) {
      setPan({ x: 0, y: 0 });
      setPanMode(false);
    } else {
      setPan((p) => clampPan(p.x, p.y, clamped));
    }
  };

  const clearLongPressTimer = () => {
    const t = touchGestureRef.current;
    if (t.longPressTimer !== null) {
      window.clearTimeout(t.longPressTimer);
      t.longPressTimer = null;
    }
  };

  const handleViewportPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (mode !== 'touch') return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const t = touchGestureRef.current;
    t.pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    if (t.pointers.size === 1) {
      t.startPos = { x: e.clientX, y: e.clientY };
      t.lastSinglePos = { x: e.clientX, y: e.clientY };
      t.startTime = performance.now();
      t.moved = false;
      t.hadMultiTouch = false;
      t.longPressed = false;
      t.twoFingerMoved = false;
      t.lastPinchDist = null;
      t.lastMid = null;

      if (panMode && zoom > 1.05) {
        return;
      }

      const { xPct, yPct } = mapClientToVideoPct(e.clientX, e.clientY);
      const xNorm = Math.round(xPct * 65535);
      const yNorm = Math.round(yPct * 65535);
      transport.sendMouseAbs(xNorm, yNorm);

      // Drag Lock OR double-tap-and-hold starts immediate drag directly on the screen
      if (dragLock || t.startTime - t.lastTapAt < 280) {
        t.draggingButton = true;
        transport.sendMouseButton(MouseButton.Left, true);
      }

      clearLongPressTimer();
      t.longPressTimer = window.setTimeout(() => {
        if (!t.moved && t.pointers.size === 1 && !t.draggingButton && !t.hadMultiTouch) {
          t.longPressed = true;
          transport.sendMouseButton(MouseButton.Right, true);
          window.setTimeout(() => transport.sendMouseButton(MouseButton.Right, false), 25);
          showTapPrint(e.clientX, e.clientY, 'right');
        }
      }, 430);
    } else if (t.pointers.size === 2) {
      t.hadMultiTouch = true;
      clearLongPressTimer();
      if (t.draggingButton) {
        t.draggingButton = false;
        transport.sendMouseButton(MouseButton.Left, false);
      }
      t.twoFingerStartTime = performance.now();
      t.twoFingerMoved = false;
      const pts = Array.from(t.pointers.values());
      t.lastPinchDist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
      t.lastMid = { x: (pts[0].x + pts[1].x) / 2, y: (pts[0].y + pts[1].y) / 2 };
    }
  };

  const handleViewportPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (mode !== 'touch') return;
    const t = touchGestureRef.current;
    if (!t.pointers.has(e.pointerId)) return;
    t.pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });

    if (t.pointers.size === 1) {
      if (t.hadMultiTouch) return;
      if (panMode && zoom > 1.05 && t.lastSinglePos) {
        const dx = e.clientX - t.lastSinglePos.x;
        const dy = e.clientY - t.lastSinglePos.y;
        t.lastSinglePos = { x: e.clientX, y: e.clientY };
        setPan((p) => clampPan(p.x + dx, p.y + dy, zoom));
        return;
      }
      if (t.startPos && Math.hypot(e.clientX - t.startPos.x, e.clientY - t.startPos.y) > 8) {
        t.moved = true;
        clearLongPressTimer();
      }
      if (t.longPressed) return;
      const { xPct, yPct } = mapClientToVideoPct(e.clientX, e.clientY);
      transport.sendMouseAbs(Math.round(xPct * 65535), Math.round(yPct * 65535));
    } else if (t.pointers.size === 2) {
      const pts = Array.from(t.pointers.values());
      const dist = Math.hypot(pts[0].x - pts[1].x, pts[0].y - pts[1].y);
      const mid = { x: (pts[0].x + pts[1].x) / 2, y: (pts[0].y + pts[1].y) / 2 };

      if (t.lastPinchDist !== null && t.lastMid !== null) {
        const distDelta = Math.abs(dist - t.lastPinchDist);
        const midDx = mid.x - t.lastMid.x;
        const midDy = mid.y - t.lastMid.y;

        if (distDelta > 4 || Math.hypot(midDx, midDy) > 4) {
          t.twoFingerMoved = true;
        }
        if (distDelta > 3) {
          const ratio = dist / Math.max(20, t.lastPinchDist);
          const nextZoom = Math.max(1, Math.min(3.5, zoom * ratio));
          setZoom(nextZoom);
          setPan((p) => clampPan(p.x + midDx, p.y + midDy, nextZoom));
        } else if (zoom > 1.05) {
          setPan((p) => clampPan(p.x + midDx, p.y + midDy, zoom));
        } else {
          // Two-finger scroll when unzoomed
          t.scrollAccumX += midDx * 0.15;
          t.scrollAccumY += midDy * 0.15;
          const sx = Math.trunc(t.scrollAccumX);
          const sy = Math.trunc(t.scrollAccumY);
          if (sx !== 0 || sy !== 0) {
            t.scrollAccumX -= sx;
            t.scrollAccumY -= sy;
            transport.sendScroll(sx, sy);
          }
        }
      }
      t.lastPinchDist = dist;
      t.lastMid = mid;
    }
  };

  const handleViewportPointerUp = (e: React.PointerEvent<HTMLDivElement>, isCancel = false) => {
    if (mode !== 'touch') return;
    const t = touchGestureRef.current;
    const countBefore = t.pointers.size;
    t.pointers.delete(e.pointerId);
    clearLongPressTimer();

    if (t.draggingButton && t.pointers.size === 0) {
      t.draggingButton = false;
      transport.sendMouseButton(MouseButton.Left, false);
      showTapPrint(e.clientX, e.clientY, 'drag');
      return;
    }

    if (!isCancel && countBefore === 2 && !t.twoFingerMoved && performance.now() - t.twoFingerStartTime < 280) {
      // Two-finger tap on screen = Right Click
      transport.sendMouseButton(MouseButton.Right, true);
      window.setTimeout(() => transport.sendMouseButton(MouseButton.Right, false), 25);
      showTapPrint(e.clientX, e.clientY, 'right');
    } else if (!isCancel && countBefore === 1 && !t.hadMultiTouch && !t.longPressed && !(panMode && zoom > 1.05)) {
      t.lastTapAt = performance.now();
      const { xPct, yPct } = mapClientToVideoPct(e.clientX, e.clientY);
      transport.sendMouseAbs(Math.round(xPct * 65535), Math.round(yPct * 65535));
      transport.sendMouseButton(MouseButton.Left, true);
      window.setTimeout(() => transport.sendMouseButton(MouseButton.Left, false), 22);
      showTapPrint(e.clientX, e.clientY, 'left');
    }

    if (t.pointers.size === 0) {
      t.lastPinchDist = null;
      t.lastMid = null;
      t.lastSinglePos = null;
      t.hadMultiTouch = false;
    }
  };

  const toggleFullscreen = () => {
    const next = !fullscreen;
    setFullscreen(next);
    if (next) {
      document.documentElement.requestFullscreen?.().catch(() => undefined);
    } else if (document.fullscreenElement) {
      document.exitFullscreen?.().catch(() => undefined);
    }
  };

  const toggleKeyboardAndFocus = () => {
    const next = !showKeyboard;
    flushSync(() => {
      setShowKeyboard(next);
    });
    if (next) {
      softInputRef.current?.focus();
    } else {
      softInputRef.current?.blur();
    }
  };

  const syncLiveInputDiff = (nextVal: string) => {
    const prevVal = prevDraftRef.current;
    if (nextVal === prevVal) return;

    let common = 0;
    const minLen = Math.min(prevVal.length, nextVal.length);
    while (common < minLen && prevVal[common] === nextVal[common]) {
      common += 1;
    }
    const deleted = prevVal.length - common;
    for (let i = 0; i < deleted; i++) {
      sendEvdevTap(EVDEV.BACKSPACE);
    }
    const added = nextVal.slice(common);
    if (added) {
      transport.sendText(added);
    }
    prevDraftRef.current = nextVal;
    setTextDraft(nextVal);
  };

  const handleLiveInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    syncLiveInputDiff(e.target.value);
  };

  const handleLiveInputKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'Backspace' && textDraft.length === 0) {
      e.preventDefault();
      sendEvdevTap(EVDEV.BACKSPACE);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      syncLiveInputDiff(e.currentTarget.value);
      sendEvdevTap(EVDEV.ENTER);
      prevDraftRef.current = '';
      setTextDraft('');
    }
  };

  const handleSoftTextSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (textDraft) {
      syncLiveInputDiff(textDraft);
    } else {
      sendEvdevTap(EVDEV.ENTER);
    }
    prevDraftRef.current = '';
    setTextDraft('');
    softInputRef.current?.focus();
  };

  return (
    <div
      style={{
        display: 'flex',
        flexDirection: 'column',
        height: '100%',
        gap: 8,
        padding: 10,
      }}
      onKeyDown={(e) => {
        if (document.activeElement?.tagName === 'INPUT') return;
        const code = domCodeToEvdev(e.code);
        if (code) {
          e.preventDefault();
          let m = mods;
          if (e.ctrlKey) m |= KeyMod.CTRL;
          if (e.altKey) m |= KeyMod.ALT;
          if (e.shiftKey) m |= KeyMod.SHIFT;
          if (e.metaKey) m |= KeyMod.SUPER;
          transport.sendKey(code, true, m);
        }
      }}
      onKeyUp={(e) => {
        if (document.activeElement?.tagName === 'INPUT') return;
        const code = domCodeToEvdev(e.code);
        if (code) {
          e.preventDefault();
          transport.sendKey(code, false, 0);
        }
      }}
    >
      {/* Live Screen Viewport */}
      <div
        ref={viewportRef}
        onPointerDown={handleViewportPointerDown}
        onPointerMove={handleViewportPointerMove}
        onPointerUp={(e) => handleViewportPointerUp(e, false)}
        onPointerCancel={(e) => handleViewportPointerUp(e, true)}
        onContextMenu={(e) => e.preventDefault()}
        style={
          fullscreen
            ? {
                position: 'fixed',
                inset: 0,
                zIndex: 100,
                background: '#050709',
                overflow: 'hidden',
                touchAction: mode === 'touch' ? 'none' : 'auto',
                userSelect: 'none',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
              }
            : {
                position: 'relative',
                flex: mode === 'touch' ? (showKeyboard ? '1 1 55%' : '1 1 auto') : showKeyboard ? '0 0 30%' : '0 0 42%',
                minHeight: 160,
                background: '#050709',
                borderRadius: 12,
                border: '1px solid var(--border-hairline)',
                overflow: 'hidden',
                touchAction: mode === 'touch' ? 'none' : 'auto',
                userSelect: 'none',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
              }
        }
      >
        <div
          style={{
            width: '100%',
            height: '100%',
            transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
            transformOrigin: 'center center',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            pointerEvents: 'none',
          }}
        >
          <video
            ref={videoRef}
            autoPlay
            playsInline
            muted
            onLoadedMetadata={() => videoRef.current?.play().catch(() => undefined)}
            style={{
              width: '100%',
              height: '100%',
              objectFit: 'contain',
              display: transport.remoteVideoStream ? 'block' : 'none',
            }}
          />
          <canvas
            ref={canvasRef}
            style={{
              width: '100%',
              height: '100%',
              objectFit: 'contain',
              display: !transport.remoteVideoStream && hasWebCodecsFrames ? 'block' : 'none',
            }}
          />
        </div>

        {!transport.remoteVideoStream && !hasWebCodecsFrames && (
          <div style={{ textAlign: 'center', padding: 16, color: 'var(--text-secondary)' }}>
            <div style={{ fontFamily: 'var(--font-display)', fontSize: 14, color: 'var(--text-primary)' }}>
              {connected ? 'Video Pipeline Active / Waiting for IDR Frame' : 'Host Display Offline'}
            </div>
            <div style={{ fontFamily: 'var(--font-mono)', fontSize: 11, marginTop: 6 }}>
              {transport.capabilities
                ? `${transport.capabilities.sessionType} · ${transport.capabilities.videoBackend} · ${transport.capabilities.inputBackend}`
                : 'Pair & connect to initiate low-latency stream'}
            </div>
            {connected && (
              <button
                className="pd-btn"
                style={{ marginTop: 10 }}
                onClick={() =>
                  transport.sendControl({
                    type: 'Rtc',
                    data: { RequestOffer: { width: 1280, height: 720, fps: 30, bitrate_kbps: 2500 } },
                  })
                }
              >
                <RotateCcw size={14} /> Negotiate WebRTC Stream
              </button>
            )}
          </div>
        )}

        {/* Top-left floating transport telemetry badge */}
        <div
          style={{
            position: 'absolute',
            top: 8,
            left: 8,
            display: 'flex',
            gap: 6,
            pointerEvents: 'none',
          }}
        >
          <span className={`pd-pill ${transport.webrtcActive ? 'live' : ''}`}>
            {transport.webrtcActive ? 'WebRTC SRTP' : 'TLS-Mux'}
          </span>
          {transport.capabilities && (
            <span className="pd-pill">
              {transport.capabilities.screenWidth}×{transport.capabilities.screenHeight}
            </span>
          )}
        </div>

        {/* Top-right floating screen touch toolbar */}
        <div
          style={{
            position: 'absolute',
            top: 8,
            right: 8,
            display: 'flex',
            gap: 6,
            zIndex: 10,
          }}
          onPointerDown={(e) => e.stopPropagation()}
          onPointerUp={(e) => e.stopPropagation()}
        >
          {fullscreen && (
            <>
              <button
                type="button"
                className="pd-btn"
                onClick={() => applyZoom(zoom - 0.5)}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                <ZoomOut size={14} />
              </button>
              <button
                type="button"
                className="pd-btn"
                onClick={() => applyZoom(zoom > 1.05 ? 1 : 2)}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                {zoom.toFixed(1)}×
              </button>
              <button
                type="button"
                className="pd-btn"
                onClick={() => applyZoom(zoom + 0.5)}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                <ZoomIn size={14} />
              </button>
              {zoom > 1.05 && (
                <button
                  type="button"
                  className={`pd-btn ${panMode ? 'pd-btn-primary' : ''}`}
                  onClick={() => setPanMode((p) => !p)}
                  style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
                >
                  Pan
                </button>
              )}
              <button
                type="button"
                className={`pd-btn ${dragLock ? 'pd-btn-primary' : ''}`}
                onClick={() => {
                  const next = !dragLock;
                  setDragLock(next);
                  if (!next) transport.sendMouseButton(MouseButton.Left, false);
                }}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                Drag
              </button>
              <button
                type="button"
                className="pd-btn"
                onClick={() => {
                  transport.sendMouseButton(MouseButton.Right, true);
                  window.setTimeout(() => transport.sendMouseButton(MouseButton.Right, false), 22);
                }}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                RMB
              </button>
              <button
                type="button"
                className="pd-btn"
                aria-label="Switch keyboard layout"
                onClick={switchHostLayout}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88, fontFamily: 'var(--font-mono)' }}
              >
                <Globe size={13} /> {hostLayoutLabel}
              </button>
              <button
                type="button"
                className={`pd-btn ${showKeyboard ? 'pd-btn-primary' : ''}`}
                onClick={toggleKeyboardAndFocus}
                style={{ minHeight: 34, padding: '0 8px', fontSize: 11, opacity: 0.88 }}
              >
                <Keyboard size={14} />
              </button>
            </>
          )}
          <button
            type="button"
            className="pd-btn"
            aria-label={fullscreen ? 'Exit fullscreen' : 'Fullscreen screen touch'}
            onClick={toggleFullscreen}
            style={{ minHeight: 34, padding: '0 8px', opacity: 0.88 }}
          >
            {fullscreen ? <Minimize size={15} /> : <Maximize size={15} />}
          </button>
        </div>

        {fullscreen && showKeyboard && (
          <div
            className="pd-card"
            onPointerDown={(e) => e.stopPropagation()}
            onPointerUp={(e) => e.stopPropagation()}
            style={{
              position: 'absolute',
              left: 8,
              right: 8,
              bottom: 8,
              zIndex: 20,
              padding: 8,
              display: 'flex',
              flexDirection: 'column',
              gap: 6,
              background: 'rgba(17, 22, 29, 0.94)',
            }}
          >
            <form onSubmit={handleSoftTextSubmit} style={{ display: 'flex', gap: 6 }}>
              <input
                ref={softInputRef}
                className="pd-input"
                style={{ minHeight: 38 }}
                autoComplete="off"
                autoCorrect="off"
                autoCapitalize="none"
                spellCheck={false}
                placeholder="Type here (sent live to laptop)..."
                value={textDraft}
                onChange={handleLiveInputChange}
                onKeyDown={handleLiveInputKeyDown}
                onCompositionStart={() => {
                  composingRef.current = true;
                }}
                onCompositionEnd={(e) => {
                  composingRef.current = false;
                  syncLiveInputDiff(e.currentTarget.value);
                }}
              />
              <button className="pd-btn pd-btn-primary" type="submit" style={{ minHeight: 38 }}>
                ↵
              </button>
            </form>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 5 }}>
              {[
                { label: 'CTRL', bit: KeyMod.CTRL },
                { label: 'ALT', bit: KeyMod.ALT },
                { label: 'SHIFT', bit: KeyMod.SHIFT },
                { label: 'SUPER', bit: KeyMod.SUPER },
              ].map((m) => (
                <button
                  key={m.label}
                  type="button"
                  className={`pd-btn ${(mods & m.bit) !== 0 ? 'pd-btn-primary' : ''}`}
                  onClick={() => toggleMod(m.bit)}
                  style={{ minHeight: 34, padding: '0 8px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
                >
                  {m.label}
                </button>
              ))}
              {[
                { label: 'ESC', code: EVDEV.ESC },
                { label: 'TAB', code: EVDEV.TAB },
                { label: 'ENTER', code: EVDEV.ENTER },
                { label: 'BKSP', code: EVDEV.BACKSPACE },
              ].map((k) => (
                <button
                  key={k.label}
                  type="button"
                  className="pd-btn"
                  onClick={() => sendEvdevTap(k.code)}
                  style={{ minHeight: 34, padding: '0 8px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
                >
                  {k.label}
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Brief post-tap fingerprint ripple (no crosshair while moving) */}
        {tapPrint && (
          <div
            key={tapPrint.id}
            style={{
              position: 'fixed',
              left: tapPrint.x,
              top: tapPrint.y,
              width: 38,
              height: 38,
              borderRadius: '50%',
              border:
                tapPrint.kind === 'right'
                  ? '2px solid var(--accent-amber)'
                  : '2px solid var(--accent-signal)',
              background:
                tapPrint.kind === 'right'
                  ? 'rgba(255, 159, 28, 0.22)'
                  : 'rgba(0, 229, 163, 0.22)',
              boxShadow:
                tapPrint.kind === 'right'
                  ? '0 0 14px rgba(255, 159, 28, 0.45)'
                  : '0 0 14px rgba(0, 229, 163, 0.45)',
              pointerEvents: 'none',
              zIndex: 120,
              animation: 'pd-tap-ripple 320ms ease-out forwards',
            }}
          />
        )}
      </div>

      {/* Mode & Sensitivity / Touch Controls Bar */}
      <div
        style={{
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'space-between',
          gap: 6,
          flexShrink: 0,
          flexWrap: 'wrap',
        }}
      >
        <div style={{ display: 'flex', gap: 6 }}>
          <button
            className={`pd-btn ${mode === 'touch' ? 'pd-btn-primary' : ''}`}
            onClick={() => setMode('touch')}
            style={{ minHeight: 40, padding: '0 10px', fontSize: 12 }}
          >
            <Hand size={14} /> Touch
          </button>
          <button
            className={`pd-btn ${mode === 'trackpad' ? 'pd-btn-primary' : ''}`}
            onClick={() => {
              setZoom(1);
              setPan({ x: 0, y: 0 });
              setMode('trackpad');
            }}
            style={{ minHeight: 40, padding: '0 10px', fontSize: 12 }}
          >
            <MousePointer size={14} /> Trackpad
          </button>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 5, flexWrap: 'wrap' }}>
          {mode === 'touch' ? (
            <>
              <button
                type="button"
                className="pd-btn"
                aria-label="Zoom out"
                disabled={zoom <= 1.01}
                onClick={() => applyZoom(zoom - 0.5)}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 12, opacity: zoom <= 1.01 ? 0.45 : 1 }}
              >
                <ZoomOut size={14} />
              </button>
              <button
                type="button"
                className={`pd-btn ${zoom > 1.05 ? 'pd-btn-primary' : ''}`}
                aria-label="Toggle zoom"
                onClick={() => applyZoom(zoom > 1.05 ? 1 : 2)}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
              >
                {zoom.toFixed(1)}×
              </button>
              <button
                type="button"
                className="pd-btn"
                aria-label="Zoom in"
                onClick={() => applyZoom(zoom + 0.5)}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 12 }}
              >
                <ZoomIn size={14} />
              </button>
              {zoom > 1.05 && (
                <button
                  type="button"
                  className={`pd-btn ${panMode ? 'pd-btn-primary' : ''}`}
                  onClick={() => setPanMode((p) => !p)}
                  style={{ minHeight: 40, padding: '0 9px', fontSize: 11 }}
                >
                  Pan
                </button>
              )}
              <button
                type="button"
                className={`pd-btn ${dragLock ? 'pd-btn-primary' : ''}`}
                onClick={() => {
                  const next = !dragLock;
                  setDragLock(next);
                  if (!next) transport.sendMouseButton(MouseButton.Left, false);
                }}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 11 }}
              >
                Drag
              </button>
              <button
                type="button"
                className="pd-btn"
                onClick={() => {
                  transport.sendMouseButton(MouseButton.Right, true);
                  window.setTimeout(() => transport.sendMouseButton(MouseButton.Right, false), 22);
                }}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 11 }}
              >
                RMB
              </button>
              <button
                type="button"
                className="pd-btn"
                onClick={toggleFullscreen}
                style={{ minHeight: 40, padding: '0 9px', fontSize: 11 }}
              >
                <Maximize size={14} /> Full
              </button>
            </>
          ) : (
            <>
              <SlidersHorizontal size={14} color="var(--text-secondary)" />
              <input
                aria-label="Trackpad sensitivity"
                type="range"
                min="0.6"
                max="3.0"
                step="0.2"
                value={sensitivity}
                onChange={(e) => setSensitivity(parseFloat(e.target.value))}
                style={{ width: 68, accentColor: 'var(--accent-signal)' }}
              />
            </>
          )}
          <button
            type="button"
            className="pd-btn"
            aria-label="Switch keyboard layout"
            onClick={switchHostLayout}
            style={{ minHeight: 40, padding: '0 9px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
          >
            <Globe size={14} /> {hostLayoutLabel}
          </button>
          <button
            className={`pd-btn ${showKeyboard ? 'pd-btn-primary' : ''}`}
            onClick={toggleKeyboardAndFocus}
            style={{ minHeight: 40, padding: '0 10px', fontSize: 12 }}
          >
            <Keyboard size={15} /> Keys
          </button>
        </div>
      </div>

      {/* Extended On-Screen Modifier & Function Keyboard */}
      {!fullscreen && showKeyboard && (
        <div
          className="pd-card"
          style={{
            padding: 8,
            display: 'flex',
            flexDirection: 'column',
            gap: 6,
            flexShrink: 0,
          }}
        >
          <form onSubmit={handleSoftTextSubmit} style={{ display: 'flex', gap: 6 }}>
            <input
              ref={softInputRef}
              className="pd-input"
              style={{ minHeight: 40 }}
              autoComplete="off"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              placeholder="Type here (sent live to laptop)..."
              value={textDraft}
              onChange={handleLiveInputChange}
              onKeyDown={handleLiveInputKeyDown}
              onCompositionStart={() => {
                composingRef.current = true;
              }}
              onCompositionEnd={(e) => {
                composingRef.current = false;
                syncLiveInputDiff(e.currentTarget.value);
              }}
            />
            <button className="pd-btn pd-btn-primary" type="submit" style={{ minHeight: 40 }}>
              ↵
            </button>
          </form>

          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 5 }}>
            {[
              { label: 'CTRL', bit: KeyMod.CTRL },
              { label: 'ALT', bit: KeyMod.ALT },
              { label: 'SHIFT', bit: KeyMod.SHIFT },
              { label: 'SUPER', bit: KeyMod.SUPER },
            ].map((m) => (
              <button
                key={m.label}
                type="button"
                className={`pd-btn ${(mods & m.bit) !== 0 ? 'pd-btn-primary' : ''}`}
                onClick={() => toggleMod(m.bit)}
                style={{ minHeight: 38, padding: '0 10px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
              >
                {m.label}
              </button>
            ))}
            <button
              type="button"
              className="pd-btn"
              onClick={switchHostLayout}
              style={{ minHeight: 38, padding: '0 10px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
            >
              <Globe size={13} /> {hostLayoutLabel}
            </button>
            {[
              { label: 'ESC', code: EVDEV.ESC },
              { label: 'TAB', code: EVDEV.TAB },
              { label: 'ENTER', code: EVDEV.ENTER },
              { label: 'BKSP', code: EVDEV.BACKSPACE },
              { label: '←', code: EVDEV.LEFT },
              { label: '↑', code: EVDEV.UP },
              { label: '↓', code: EVDEV.DOWN },
              { label: '→', code: EVDEV.RIGHT },
            ].map((k) => (
              <button
                key={k.label}
                type="button"
                className="pd-btn"
                onClick={() => sendEvdevTap(k.code)}
                style={{ minHeight: 38, padding: '0 10px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
              >
                {k.label}
              </button>
            ))}
            <button
              type="button"
              className="pd-btn"
              onClick={() => setShowFKeys((v) => !v)}
              style={{ minHeight: 38, padding: '0 10px', fontSize: 11, fontFamily: 'var(--font-mono)' }}
            >
              F1-F12
            </button>
          </div>

          {showFKeys && (
            <div style={{ display: 'grid', gridTemplateColumns: 'repeat(6, 1fr)', gap: 4 }}>
              {[
                EVDEV.F1, EVDEV.F2, EVDEV.F3, EVDEV.F4, EVDEV.F5, EVDEV.F6,
                EVDEV.F7, EVDEV.F8, EVDEV.F9, EVDEV.F10, EVDEV.F11, EVDEV.F12,
              ].map((code, idx) => (
                <button
                  key={code}
                  type="button"
                  className="pd-btn"
                  onClick={() => sendEvdevTap(code)}
                  style={{ minHeight: 36, fontSize: 11, fontFamily: 'var(--font-mono)' }}
                >
                  F{idx + 1}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      {/* Virtual Trackpad Surface (Thumb-zone Primary Area in Trackpad mode) */}
      {mode === 'trackpad' && (
      <div
        data-testid="virtual-trackpad"
        onPointerDown={handleTrackpadPointerDown}
        onPointerMove={handleTrackpadPointerMove}
        onPointerUp={handleTrackpadPointerUp}
        onPointerCancel={handleTrackpadPointerUp}
        style={{
          flex: 1,
          minHeight: 140,
          background:
            'radial-gradient(circle at 50% 45%, rgba(0, 229, 163, 0.05), transparent 65%), var(--bg-trackpad)',
          border: '1px solid var(--border-hairline)',
          borderRadius: 14,
          touchAction: 'none',
          userSelect: 'none',
          display: 'flex',
          flexDirection: 'column',
          justifyContent: 'space-between',
          padding: 12,
          position: 'relative',
        }}
      >
        <div
          style={{
            display: 'flex',
            justifyContent: 'space-between',
            fontFamily: 'var(--font-mono)',
            fontSize: 10,
            color: 'var(--text-muted)',
            pointerEvents: 'none',
          }}
        >
          <span>VIRTUAL TRACKPAD // 1F MOVE · TAP CLICK</span>
          <span>2F SCROLL · 2F TAP RMB</span>
        </div>

        <div
          style={{
            alignSelf: 'center',
            display: 'flex',
            alignItems: 'center',
            gap: 6,
            color: 'var(--text-muted)',
            fontSize: 11,
            fontFamily: 'var(--font-mono)',
            pointerEvents: 'none',
          }}
        >
          <Maximize2 size={14} /> Double-tap + hold to drag
        </div>

        {/* Bottom Thumb Mouse Buttons */}
        <div
          style={{ display: 'grid', gridTemplateColumns: '2fr 1fr 1fr 2fr', gap: 6 }}
          onPointerDown={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="pd-btn"
            style={{ minHeight: 48 }}
            onPointerDown={() => transport.sendMouseButton(MouseButton.Left, true)}
            onPointerUp={() => transport.sendMouseButton(MouseButton.Left, false)}
          >
            LEFT
          </button>
          <button
            type="button"
            className={`pd-btn ${dragLock ? 'pd-btn-primary' : ''}`}
            style={{ minHeight: 48, fontSize: 11 }}
            onClick={() => {
              const next = !dragLock;
              setDragLock(next);
              transport.sendMouseButton(MouseButton.Left, next);
            }}
          >
            DRAG
          </button>
          <button
            type="button"
            className="pd-btn"
            style={{ minHeight: 48, fontSize: 11 }}
            onPointerDown={() => transport.sendMouseButton(MouseButton.Middle, true)}
            onPointerUp={() => transport.sendMouseButton(MouseButton.Middle, false)}
          >
            MID
          </button>
          <button
            type="button"
            className="pd-btn"
            style={{ minHeight: 48 }}
            onPointerDown={() => transport.sendMouseButton(MouseButton.Right, true)}
            onPointerUp={() => transport.sendMouseButton(MouseButton.Right, false)}
          >
            RIGHT
          </button>
        </div>
      </div>
      )}
    </div>
  );
};
