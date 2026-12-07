import React, { useEffect, useRef, useState } from 'react';
import { Terminal as XTerm } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { WebLinksAddon } from '@xterm/addon-web-links';
import '@xterm/xterm/css/xterm.css';
import { Keyboard, Plus, RefreshCw, X } from 'lucide-react';
import type { PocketDeskTransport } from '../transport/multiplexer';

interface Props {
  transport: PocketDeskTransport;
  connected: boolean;
}

const enc = new TextEncoder();

export const TerminalView: React.FC<Props> = ({ transport, connected }) => {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<XTerm | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const cmdInputRef = useRef<HTMLInputElement | null>(null);
  const composingRef = useRef(false);
  const prevDraftRef = useRef('');
  const autoOpenedRef = useRef(false);
  const [sessions, setSessions] = useState<string[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const activeIdRef = useRef<string | null>(null);
  const [ctrlArmed, setCtrlArmed] = useState(false);
  const ctrlArmedRef = useRef(false);
  const [liveDraft, setLiveDraft] = useState('');

  useEffect(() => {
    activeIdRef.current = activeId;
  }, [activeId]);

  useEffect(() => {
    ctrlArmedRef.current = ctrlArmed;
  }, [ctrlArmed]);

  useEffect(() => {
    if (!containerRef.current) return;
    const term = new XTerm({
      cursorBlink: true,
      fontFamily: "'JetBrains Mono', ui-monospace, monospace",
      fontSize: 13,
      scrollback: 5000,
      theme: {
        background: '#080b0f',
        foreground: '#e8eef5',
        cursor: '#00e5a3',
        selectionBackground: 'rgba(0, 229, 163, 0.25)',
        green: '#00e5a3',
        brightGreen: '#3effc4',
        yellow: '#ff9f1c',
        red: '#ff4d5a',
      },
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new WebLinksAddon());
    term.open(containerRef.current);
    fit.fit();
    termRef.current = term;
    fitRef.current = fit;

    const disposable = term.onData((str) => {
      const sid = activeIdRef.current;
      if (!sid) return;
      let bytes = enc.encode(str);
      if (ctrlArmedRef.current && str.length === 1) {
        const code = str.toUpperCase().charCodeAt(0);
        if (code >= 64 && code <= 95) {
          bytes = new Uint8Array([code - 64]);
        }
        ctrlArmedRef.current = false;
        setCtrlArmed(false);
      }
      transport.sendPtyInput(sid, bytes);
    });

    const onResize = () => {
      fit.fit();
      const sid = activeIdRef.current;
      if (sid && termRef.current) {
        transport.sendControl({
          type: 'PtyReq',
          data: { Resize: { session_id: sid, cols: termRef.current.cols, rows: termRef.current.rows } },
        });
      }
    };
    window.addEventListener('resize', onResize);

    return () => {
      window.removeEventListener('resize', onResize);
      disposable.dispose();
      term.dispose();
    };
  }, [transport]);

  useEffect(() => {
    const unsubPty = transport.subscribePty((sid, data) => {
      if (sid === activeIdRef.current) {
        termRef.current?.write(data);
      }
    });

    const unsubCtrl = transport.subscribeControl((msg) => {
      if (msg.type === 'PtyRes' && msg.data?.Opened) {
        const info = msg.data.Opened.session;
        const replayB64 = msg.data.Opened.replay_b64 as string;
        transport.registerPtySession(info.session_id);
        setSessions((prev) =>
          prev.includes(info.session_id) ? prev : [...prev, info.session_id]
        );
        setActiveId(info.session_id);
        activeIdRef.current = info.session_id;
        if (replayB64) {
          const bin = atob(replayB64);
          const bytes = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
          termRef.current?.reset();
          termRef.current?.write(bytes);
        }
      } else if (msg.type === 'PtyRes' && msg.data?.Sessions) {
        const list = (msg.data.Sessions.sessions as any[]).map((s) => s.session_id);
        setSessions(list);
        if (list.length > 0 && !activeIdRef.current) {
          const first = list[0];
          setActiveId(first);
          activeIdRef.current = first;
          transport.sendControl({
            type: 'PtyReq',
            data: {
              Attach: {
                session_id: first,
                last_seq: 0,
                cols: termRef.current?.cols ?? 80,
                rows: termRef.current?.rows ?? 24,
              },
            },
          });
        } else if (list.length === 0 && !autoOpenedRef.current) {
          autoOpenedRef.current = true;
          openNewSession();
        }
      }
    });

    return () => {
      unsubPty();
      unsubCtrl();
    };
  }, [transport]);

  useEffect(() => {
    if (connected && !activeId) {
      autoOpenedRef.current = false;
      transport.sendControl({ type: 'PtyReq', data: 'List' });
    }
  }, [connected]);

  const openNewSession = () => {
    const cols = termRef.current?.cols ?? 80;
    const rows = termRef.current?.rows ?? 24;
    fitRef.current?.fit();
    transport.sendControl({
      type: 'PtyReq',
      data: { Open: { session_id: null, cols, rows, shell: null } },
    });
  };

  const sendShortcut = (seq: string) => {
    const sid = activeIdRef.current;
    if (!sid) return;
    transport.sendPtyInput(sid, enc.encode(seq));
  };

  const syncLivePtyDiff = (nextVal: string) => {
    const sid = activeIdRef.current;
    const prevVal = prevDraftRef.current;
    if (nextVal === prevVal) return;

    const prevChars = Array.from(prevVal);
    const nextChars = Array.from(nextVal);
    let common = 0;
    const minLen = Math.min(prevChars.length, nextChars.length);
    while (common < minLen && prevChars[common] === nextChars[common]) {
      common += 1;
    }
    const deleted = prevChars.length - common;
    if (sid && deleted > 0) {
      transport.sendPtyInput(sid, new Uint8Array(deleted).fill(0x7f));
    }
    const added = nextChars.slice(common).join('');
    if (sid && added) {
      if (ctrlArmedRef.current && added.length === 1) {
        const code = added.toUpperCase().charCodeAt(0);
        if (code >= 64 && code <= 95) {
          transport.sendPtyInput(sid, new Uint8Array([code - 64]));
          ctrlArmedRef.current = false;
          setCtrlArmed(false);
          prevDraftRef.current = '';
          setLiveDraft('');
          return;
        }
      }
      transport.sendPtyInput(sid, enc.encode(added));
    }
    prevDraftRef.current = nextVal;
    setLiveDraft(nextVal);
  };

  const handleMobileInputChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    syncLivePtyDiff(e.target.value);
  };

  const handleMobileInputKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    const sid = activeIdRef.current;
    if (!sid) return;
    if (e.key === 'Backspace' && liveDraft.length === 0) {
      e.preventDefault();
      transport.sendPtyInput(sid, new Uint8Array([0x7f]));
    } else if (e.key === 'Enter') {
      e.preventDefault();
      syncLivePtyDiff(e.currentTarget.value);
      transport.sendPtyInput(sid, enc.encode('\r'));
      prevDraftRef.current = '';
      setLiveDraft('');
    }
  };

  const handleMobileInputSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const sid = activeIdRef.current;
    if (!sid) return;
    if (liveDraft) {
      syncLivePtyDiff(liveDraft);
    }
    transport.sendPtyInput(sid, enc.encode('\r'));
    prevDraftRef.current = '';
    setLiveDraft('');
    cmdInputRef.current?.focus();
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', padding: 10, gap: 8 }}>
      {/* Session Tab Bar */}
      <div style={{ display: 'flex', alignItems: 'center', gap: 6, overflowX: 'auto', flexShrink: 0 }}>
        {sessions.map((sid, idx) => (
          <div
            key={sid}
            className={`pd-pill ${sid === activeId ? 'live' : ''}`}
            style={{ cursor: 'pointer', minHeight: 36, padding: '0 10px' }}
            onClick={() => {
              setActiveId(sid);
              transport.sendControl({
                type: 'PtyReq',
                data: {
                  Attach: {
                    session_id: sid,
                    last_seq: 0,
                    cols: termRef.current?.cols ?? 80,
                    rows: termRef.current?.rows ?? 24,
                  },
                },
              });
            }}
          >
            <span>PTY #{idx + 1}</span>
            <button
              type="button"
              style={{
                background: 'none',
                border: 'none',
                color: 'inherit',
                padding: 0,
                cursor: 'pointer',
                display: 'inline-flex',
              }}
              onClick={(e) => {
                e.stopPropagation();
                transport.unregisterPtySession(sid);
                transport.sendControl({ type: 'PtyReq', data: { Close: { session_id: sid } } });
                setSessions((prev) => prev.filter((id) => id !== sid));
                if (activeId === sid) setActiveId(null);
              }}
            >
              <X size={13} />
            </button>
          </div>
        ))}
        <button className="pd-btn" style={{ minHeight: 36, padding: '0 10px' }} onClick={openNewSession}>
          <Plus size={14} /> Shell
        </button>
        <button
          className="pd-btn"
          style={{ minHeight: 36, padding: '0 10px' }}
          onClick={() => transport.sendControl({ type: 'PtyReq', data: 'List' })}
        >
          <RefreshCw size={14} />
        </button>
        <button
          type="button"
          className="pd-btn pd-btn-primary"
          aria-label="Open terminal keyboard"
          style={{ minHeight: 36, padding: '0 10px' }}
          onClick={() => cmdInputRef.current?.focus()}
        >
          <Keyboard size={14} />
        </button>
      </div>

      {/* xterm.js Canvas */}
      <div
        ref={containerRef}
        data-testid="pty-terminal"
        onPointerUp={(e) => {
          if (e.pointerType === 'touch' || window.matchMedia?.('(pointer: coarse)').matches) {
            window.setTimeout(() => cmdInputRef.current?.focus(), 0);
          } else {
            termRef.current?.focus();
          }
        }}
        onClick={() => {
          if (window.matchMedia?.('(pointer: coarse)').matches) {
            window.setTimeout(() => cmdInputRef.current?.focus(), 0);
          }
        }}
        style={{
          flex: 1,
          minHeight: 0,
          background: '#080b0f',
          borderRadius: 12,
          border: '1px solid var(--border-hairline)',
          padding: 6,
          overflow: 'hidden',
        }}
      />

      {/* Reliable Mobile Soft-Keyboard Input Line (live PTY stream) */}
      <form onSubmit={handleMobileInputSubmit} style={{ display: 'flex', gap: 6, flexShrink: 0 }}>
        <input
          ref={cmdInputRef}
          className="pd-input"
          style={{ minHeight: 40, fontSize: 13 }}
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="none"
          spellCheck={false}
          placeholder="Tap here to type in terminal (live)..."
          value={liveDraft}
          onChange={handleMobileInputChange}
          onKeyDown={handleMobileInputKeyDown}
          onCompositionStart={() => {
            composingRef.current = true;
          }}
          onCompositionEnd={(e) => {
            composingRef.current = false;
            syncLivePtyDiff(e.currentTarget.value);
          }}
        />
        <button className="pd-btn pd-btn-primary" type="submit" style={{ minHeight: 40, padding: '0 14px' }}>
          ↵
        </button>
      </form>

      {/* Thumb-Friendly Sticky PTY Control Keys */}
      <div
        style={{
          display: 'flex',
          gap: 6,
          overflowX: 'auto',
          flexShrink: 0,
          paddingBottom: 2,
        }}
      >
        {[
          { label: 'ESC', seq: '\x1b' },
          { label: 'TAB', seq: '\t' },
          { label: 'CTRL+C', seq: '\x03' },
          { label: 'CTRL+D', seq: '\x04' },
          { label: 'CTRL+Z', seq: '\x1a' },
          { label: '↑', seq: '\x1b[A' },
          { label: '↓', seq: '\x1b[B' },
          { label: '←', seq: '\x1b[D' },
          { label: '→', seq: '\x1b[C' },
          { label: '/', seq: '/' },
          { label: '|', seq: '|' },
          { label: '~', seq: '~' },
          { label: '-', seq: '-' },
        ].map((k) => (
          <button
            key={k.label}
            type="button"
            className="pd-btn"
            style={{
              minHeight: 42,
              minWidth: 48,
              padding: '0 10px',
              fontFamily: 'var(--font-mono)',
              fontSize: 12,
              flexShrink: 0,
            }}
            onClick={() => sendShortcut(k.seq)}
          >
            {k.label}
          </button>
        ))}
        <button
          type="button"
          className={`pd-btn ${ctrlArmed ? 'pd-btn-primary' : ''}`}
          style={{ minHeight: 42, padding: '0 12px', fontFamily: 'var(--font-mono)', fontSize: 12 }}
          onClick={() => setCtrlArmed((c) => !c)}
        >
          CTRL
        </button>
      </div>
    </div>
  );
};
