import React, { useEffect, useRef, useState } from 'react';
import jsQR from 'jsqr';
import { Camera, KeyRound, Link2, ShieldCheck, Trash2, Wifi } from 'lucide-react';
import {
  completePairing,
  getOrCreateIdentity,
  listPairedHosts,
  parsePairingInput,
  removePairedHost,
  type ClientIdentity,
  type PairedHostRecord,
} from '../crypto/identity';

interface Props {
  onConnectHost: (host: PairedHostRecord, identity: ClientIdentity) => void;
  activeHostId?: string;
  initialPairUri?: string;
}

export const PairingView: React.FC<Props> = ({ onConnectHost, activeHostId, initialPairUri }) => {
  const [identity, setIdentity] = useState<ClientIdentity | null>(null);
  const [hosts, setHosts] = useState<PairedHostRecord[]>([]);
  const [pairUri, setPairUri] = useState(initialPairUri ?? '');
  const [pin, setPin] = useState('');
  const [endpointOverride, setEndpointOverride] = useState('');
  const [status, setStatus] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const videoRef = useRef<HTMLVideoElement | null>(null);

  useEffect(() => {
    if (initialPairUri) setPairUri(initialPairUri);
  }, [initialPairUri]);

  useEffect(() => {
    getOrCreateIdentity().then(setIdentity);
    listPairedHosts().then(setHosts);
  }, []);

  const runPairing = async (rawUri: string, pinOverride?: string) => {
    const id = identity ?? (await getOrCreateIdentity());
    setStatus(null);
    const parsed = parsePairingInput(rawUri);
    const effectivePin = (pinOverride ?? parsed.pin ?? pin).trim();
    if (!effectivePin) {
      setPairUri(rawUri);
      setStatus('QR scanned — enter 6-digit PIN to complete pairing.');
      return;
    }
    const record = await completePairing(
      parsed.payload,
      effectivePin,
      id,
      endpointOverride.trim() || undefined
    );
    setHosts(await listPairedHosts());
    setPairUri('');
    setPin('');
    setStatus(`Paired cryptographically with ${parsed.payload.host_name}`);
    onConnectHost(record, id);
  };

  useEffect(() => {
    if (!scanning) return;
    let cancelled = false;
    let stream: MediaStream | null = null;
    const canvas = document.createElement('canvas');
    const ctx = canvas.getContext('2d');

    navigator.mediaDevices
      ?.getUserMedia({ video: { facingMode: 'environment' } })
      .then((s) => {
        if (cancelled) {
          s.getTracks().forEach((t) => t.stop());
          return;
        }
        stream = s;
        if (videoRef.current) {
          videoRef.current.srcObject = s;
          videoRef.current.play().catch(() => undefined);
        }
        const tick = () => {
          if (cancelled) return;
          const v = videoRef.current;
          if (v && v.readyState >= 2 && ctx) {
            canvas.width = v.videoWidth;
            canvas.height = v.videoHeight;
            ctx.drawImage(v, 0, 0);
            const img = ctx.getImageData(0, 0, canvas.width, canvas.height);
            const code = jsQR(img.data, img.width, img.height);
            if (code?.data) {
              setPairUri(code.data);
              setScanning(false);
              runPairing(code.data).catch((err: any) => {
                setStatus(err?.message || 'QR pairing failed');
              });
              return;
            }
          }
          requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      })
      .catch((err) => {
        setStatus(`Camera access unavailable: ${err.message}`);
        setScanning(false);
      });

    return () => {
      cancelled = true;
      stream?.getTracks().forEach((t) => t.stop());
    };
  }, [scanning]);

  const handlePair = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      await runPairing(pairUri, pin);
    } catch (err: any) {
      setStatus(err?.message || 'Pairing failed');
    }
  };

  return (
    <div style={{ height: '100%', overflowY: 'auto', padding: 12, display: 'flex', flexDirection: 'column', gap: 12 }}>
      {/* Device Zero-Trust Identity Card */}
      <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
        <div style={{ display: 'flex', alignItems: 'center', gap: 8, fontFamily: 'var(--font-display)', fontWeight: 600 }}>
          <KeyRound size={16} color="var(--accent-signal)" /> Mobile Ed25519 Identity
        </div>
        <div style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--text-secondary)', wordBreak: 'break-all' }}>
          Device ID: {identity?.deviceId ?? 'Generating...'}
        </div>
        <div style={{ fontFamily: 'var(--font-mono)', fontSize: 10, color: 'var(--text-muted)', wordBreak: 'break-all' }}>
          PubKey: {identity?.ed25519PubB64}
        </div>
      </div>

      {/* Paired Hosts */}
      {hosts.length > 0 && (
        <div className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ fontSize: 13, fontWeight: 600 }}>Trusted Paired Laptops</div>
          {hosts.map((h) => (
            <div
              key={h.hostId}
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                gap: 8,
                padding: 10,
                background: 'var(--bg-canvas)',
                borderRadius: 10,
                border:
                  h.hostId === activeHostId
                    ? '1px solid var(--accent-signal)'
                    : '1px solid var(--border-hairline)',
              }}
            >
              <div style={{ minWidth: 0 }}>
                <div style={{ fontWeight: 600, fontSize: 13 }}>{h.hostName}</div>
                <div style={{ fontFamily: 'var(--font-mono)', fontSize: 10, color: 'var(--text-muted)' }}>
                  {h.endpoint} · SPKI {h.spkiSha256.slice(0, 12)}…
                </div>
              </div>
              <div style={{ display: 'flex', gap: 6 }}>
                <button
                  className="pd-btn pd-btn-primary"
                  style={{ minHeight: 40, padding: '0 12px' }}
                  onClick={() => identity && onConnectHost(h, identity)}
                >
                  <Wifi size={15} /> Connect
                </button>
                <button
                  className="pd-btn pd-btn-danger"
                  style={{ minHeight: 40, padding: '0 10px' }}
                  onClick={async () => {
                    await removePairedHost(h.hostId);
                    setHosts(await listPairedHosts());
                  }}
                >
                  <Trash2 size={15} />
                </button>
              </div>
            </div>
          ))}
        </div>
      )}

      {/* One-Time QR / PIN Zero-Trust Pairing Form */}
      <form onSubmit={handlePair} className="pd-card" style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
          <span style={{ fontSize: 13, fontWeight: 600, display: 'flex', alignItems: 'center', gap: 6 }}>
            <ShieldCheck size={16} color="var(--accent-signal)" /> Pair New Laptop (X25519 + PIN)
          </span>
          <button
            type="button"
            className="pd-btn"
            style={{ minHeight: 36, padding: '0 10px', fontSize: 12 }}
            onClick={() => setScanning((s) => !s)}
          >
            <Camera size={14} /> {scanning ? 'Stop' : 'Scan QR'}
          </button>
        </div>

        {scanning && (
          <video
            ref={videoRef}
            playsInline
            muted
            style={{ width: '100%', maxHeight: 220, borderRadius: 10, background: '#000' }}
          />
        )}

        <input
          className="pd-input"
          placeholder="Paste https://.../#pair=... or pocketdesk://pair?... URI"
          value={pairUri}
          onChange={(e) => setPairUri(e.target.value)}
          required
        />

        <input
          className="pd-input"
          placeholder="6-digit PIN (auto-filled when scanning QR)"
          inputMode="numeric"
          maxLength={6}
          value={pin}
          onChange={(e) => setPin(e.target.value)}
        />

        <input
          className="pd-input"
          placeholder="Optional endpoint override (e.g. https://192.168.1.42:8443)"
          value={endpointOverride}
          onChange={(e) => setEndpointOverride(e.target.value)}
        />

        <button className="pd-btn pd-btn-primary" type="submit">
          <Link2 size={16} /> Verify Keys & Pair Device
        </button>

        {status && (
          <div style={{ fontFamily: 'var(--font-mono)', fontSize: 11, color: 'var(--accent-amber)' }}>
            {status}
          </div>
        )}
      </form>
    </div>
  );
};
