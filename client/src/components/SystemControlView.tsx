import React, { useEffect, useState } from 'react';
import {
  BatteryCharging,
  Clipboard,
  Cpu,
  HardDrive,
  Lock,
  Moon,
  Power,
  RotateCw,
  ShieldAlert,
  Square,
  Sun,
  Thermometer,
  Unlock,
  Volume2,
  VolumeX,
  Wifi,
} from 'lucide-react';
import type { AuditEventSummary, PocketDeskTransport } from '../transport/multiplexer';

interface Props {
  transport: PocketDeskTransport;
  connected: boolean;
}

export const SystemControlView: React.FC<Props> = ({ transport, connected }) => {
  const t = transport.telemetry;
  const [clipText, setClipText] = useState('');
  const [autoClip, setAutoClip] = useState(true);
  const [unlockPass, setUnlockPass] = useState('');
  const [wolMac, setWolMac] = useState('');
  const [auditEvents, setAuditEvents] = useState<AuditEventSummary[]>([]);
  const [actionBanner, setActionBanner] = useState<string | null>(null);

  useEffect(() => {
    const unsub = transport.subscribeControl((msg) => {
      if (msg.type === 'Clipboard' && msg.data?.HostClipboardChanged) {
        const text = msg.data.HostClipboardChanged.text as string;
        setClipText(text);
        if (autoClip && navigator.clipboard?.writeText) {
          navigator.clipboard.writeText(text).catch(() => undefined);
        }
      } else if (msg.type === 'SysResult') {
        if (msg.data?.audit_events) {
          setAuditEvents(msg.data.audit_events);
        } else {
          setActionBanner(msg.data?.message ?? null);
        }
      }
    });
    return unsub;
  }, [transport, autoClip]);

  useEffect(() => {
    if (connected) {
      transport.sendControl({ type: 'Sys', data: 'GetTelemetry' });
      transport.sendControl({ type: 'Sys', data: { GetAuditLog: { limit: 15 } } });
    }
  }, [connected]);

  const sendSys = (action: unknown) => {
    transport.sendControl({ type: 'Sys', data: action });
  };

  const ramPct = t && t.ram_total_bytes > 0 ? (t.ram_used_bytes / t.ram_total_bytes) * 100 : 0;
  const diskPct = t && t.disk_total_bytes > 0 ? (t.disk_used_bytes / t.disk_total_bytes) * 100 : 0;

  return (
    <div style={{ height: '100%', overflowY: 'auto', padding: 10, display: 'flex', flexDirection: 'column', gap: 10 }}>
      {actionBanner && (
        <div className="pd-card" style={{ borderColor: 'var(--accent-signal)', fontSize: 12, fontFamily: 'var(--font-mono)' }}>
          {actionBanner}
        </div>
      )}

      {/* Telemetry Gauges */}
      <div style={{ display: 'grid', gridTemplateColumns: 'repeat(2, 1fr)', gap: 8 }}>
        <div className="pd-card">
          <div style={{ display: 'flex', justifyContent: 'space-between', color: 'var(--text-secondary)', fontSize: 11 }}>
            <span>CPU LOAD</span>
            <Cpu size={14} color="var(--accent-signal)" />
          </div>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {t ? `${t.cpu_percent.toFixed(1)}%` : '--'}
          </div>
        </div>

        <div className="pd-card">
          <div style={{ display: 'flex', justifyContent: 'space-between', color: 'var(--text-secondary)', fontSize: 11 }}>
            <span>MEMORY</span>
            <HardDrive size={14} color="var(--accent-signal)" />
          </div>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 22, fontWeight: 600, marginTop: 4 }}>
            {t ? `${ramPct.toFixed(0)}%` : '--'}
          </div>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 10, color: 'var(--text-muted)' }}>
            {t ? `${(t.ram_used_bytes / 1e9).toFixed(1)} / ${(t.ram_total_bytes / 1e9).toFixed(1)} GB` : ''}
          </div>
        </div>

        <div className="pd-card">
          <div style={{ display: 'flex', justifyContent: 'space-between', color: 'var(--text-secondary)', fontSize: 11 }}>
            <span>THERMAL / DISK</span>
            <Thermometer size={14} color="var(--accent-amber)" />
          </div>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 18, fontWeight: 600, marginTop: 4 }}>
            {t?.temp_celsius != null ? `${t.temp_celsius.toFixed(0)}°C` : 'N/A'} · {diskPct.toFixed(0)}%
          </div>
        </div>

        <div className="pd-card">
          <div style={{ display: 'flex', justifyContent: 'space-between', color: 'var(--text-secondary)', fontSize: 11 }}>
            <span>BATTERY</span>
            <BatteryCharging size={14} color="var(--accent-signal)" />
          </div>
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 18, fontWeight: 600, marginTop: 4 }}>
            {t?.battery_percent != null
              ? `${t.battery_percent.toFixed(0)}% ${t.battery_charging ? '⚡' : ''}`
              : 'AC / N/A'}
          </div>
        </div>
      </div>

      {/* Audio, Brightness & WakeLock */}
      <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 12 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <button
            className="pd-btn"
            style={{ minWidth: 44 }}
            onClick={() =>
              sendSys({
                SetVolume: {
                  percent: t?.volume_percent ?? 50,
                  muted: !(t?.volume_muted ?? false),
                },
              })
            }
          >
            {t?.volume_muted ? <VolumeX size={16} /> : <Volume2 size={16} />}
          </button>
          <input
            aria-label="Host Volume"
            type="range"
            min="0"
            max="100"
            value={t?.volume_percent ?? 50}
            onChange={(e) =>
              sendSys({ SetVolume: { percent: Number(e.target.value), muted: false } })
            }
            style={{ flex: 1, accentColor: 'var(--accent-signal)' }}
          />
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, width: 38 }}>
            {t?.volume_percent ?? '--'}%
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
          <div style={{ width: 44, display: 'flex', justifyContent: 'center' }}>
            <Sun size={18} color="var(--accent-amber)" />
          </div>
          <input
            aria-label="Screen Brightness"
            type="range"
            min="5"
            max="100"
            value={t?.brightness_percent ?? 75}
            onChange={(e) => sendSys({ SetBrightness: { percent: Number(e.target.value) } })}
            style={{ flex: 1, accentColor: 'var(--accent-amber)' }}
          />
          <span style={{ fontFamily: 'var(--font-mono)', fontSize: 12, width: 38 }}>
            {t?.brightness_percent ?? '--'}%
          </span>
        </div>

        <button
          className={`pd-btn ${t?.wakelock_active ? 'pd-btn-primary' : ''}`}
          onClick={() => sendSys({ SetWakeLock: { enabled: !(t?.wakelock_active ?? false) } })}
        >
          <Moon size={16} />
          {t?.wakelock_active ? 'WakeLock Active (Sleep Inhibited)' : 'Enable Laptop WakeLock'}
        </button>
      </div>

      {/* Bidirectional Clipboard Sync */}
      <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <span style={{ fontSize: 13, fontWeight: 600, display: 'flex', alignItems: 'center', gap: 6 }}>
            <Clipboard size={15} color="var(--accent-signal)" /> Real-Time Clipboard Sync
          </span>
          <button
            className={`pd-btn ${autoClip ? 'pd-btn-primary' : ''}`}
            style={{ minHeight: 34, padding: '0 10px', fontSize: 11 }}
            onClick={() => setAutoClip((v) => !v)}
          >
            Auto {autoClip ? 'ON' : 'OFF'}
          </button>
        </div>
        <textarea
          className="pd-input"
          rows={3}
          style={{ minHeight: 74, resize: 'vertical' }}
          placeholder="Paste text to push to laptop clipboard..."
          value={clipText}
          onChange={(e) => setClipText(e.target.value)}
        />
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            className="pd-btn pd-btn-primary"
            style={{ flex: 1 }}
            onClick={() =>
              transport.sendControl({
                type: 'Clipboard',
                data: { SetHostClipboard: { text: clipText } },
              })
            }
          >
            Push to Laptop
          </button>
          <button
            className="pd-btn"
            style={{ flex: 1 }}
            onClick={async () => {
              if (navigator.clipboard?.readText) {
                const txt = await navigator.clipboard.readText().catch(() => '');
                if (txt) {
                  setClipText(txt);
                  transport.sendControl({
                    type: 'Clipboard',
                    data: { SetHostClipboard: { text: txt } },
                  });
                }
              }
            }}
          >
            Sync Phone → Host
          </button>
        </div>
      </div>

      {/* Lock / Unlock & Power Controls */}
      <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
        <div style={{ fontSize: 13, fontWeight: 600 }}>Session & Power Control</div>
        <div style={{ display: 'flex', gap: 8 }}>
          <button className="pd-btn" style={{ flex: 1 }} onClick={() => sendSys('LockScreen')}>
            <Lock size={15} /> Lock Screen
          </button>
          <button
            className="pd-btn pd-btn-danger"
            onClick={() => {
              if (window.confirm('Reboot host laptop now?')) sendSys({ Reboot: { confirm: true } });
            }}
          >
            <RotateCw size={15} /> Reboot
          </button>
          <button
            className="pd-btn pd-btn-danger"
            onClick={() => {
              if (window.confirm('Power off host laptop now?'))
                sendSys({ Shutdown: { confirm: true } });
            }}
          >
            <Power size={15} /> Off
          </button>
          <button
            className="pd-btn pd-btn-danger"
            onClick={() => {
              if (
                window.confirm(
                  'Stop PocketDesk agent and all capture/tunnel processes to free laptop CPU?'
                )
              ) {
                sendSys({ StopAgent: { confirm: true } });
              }
            }}
          >
            <Square size={14} /> Stop Agent
          </button>
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!unlockPass) return;
            sendSys({ UnlockInject: { password: unlockPass } });
            setUnlockPass('');
          }}
          style={{ display: 'flex', gap: 6, marginTop: 4 }}
        >
          <input
            className="pd-input"
            type="password"
            placeholder="Lock-screen password (injected via HAL)..."
            value={unlockPass}
            onChange={(e) => setUnlockPass(e.target.value)}
          />
          <button className="pd-btn" type="submit">
            <Unlock size={15} /> Unlock
          </button>
        </form>

        <div style={{ display: 'flex', gap: 6, marginTop: 4 }}>
          <input
            className="pd-input"
            placeholder="Wake-on-LAN MAC (AA:BB:CC:DD:EE:FF)"
            value={wolMac}
            onChange={(e) => setWolMac(e.target.value)}
          />
          <button
            className="pd-btn"
            onClick={() => wolMac && sendSys({ WakeOnLan: { mac: wolMac, broadcast_ip: null } })}
          >
            <Wifi size={15} /> WoL
          </button>
        </div>
      </div>

      {/* Security Audit Log */}
      <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <span style={{ fontSize: 13, fontWeight: 600, display: 'flex', alignItems: 'center', gap: 6 }}>
            <ShieldAlert size={15} color="var(--accent-signal)" /> Local Security Audit Log
          </span>
          <button
            className="pd-btn"
            style={{ minHeight: 34, padding: '0 10px', fontSize: 11 }}
            onClick={() => sendSys({ GetAuditLog: { limit: 15 } })}
          >
            Refresh
          </button>
        </div>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 4 }}>
          {auditEvents.map((ev, i) => (
            <div
              key={`${ev.timestamp_ms}-${i}`}
              style={{
                fontFamily: 'var(--font-mono)',
                fontSize: 10,
                padding: '6px 8px',
                borderRadius: 6,
                background: 'var(--bg-canvas)',
                borderLeft: `3px solid ${
                  ev.outcome === 'ok' ? 'var(--accent-signal)' : 'var(--accent-danger)'
                }`,
              }}
            >
              <div>
                {new Date(ev.timestamp_ms).toLocaleTimeString()} · <strong>{ev.event_type}</strong> ({ev.outcome})
              </div>
              <div style={{ color: 'var(--text-muted)' }}>
                {ev.peer_ip} — {ev.detail}
              </div>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
};
