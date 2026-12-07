import React, { useEffect, useMemo, useRef, useState } from 'react';
import {
  Activity,
  FolderOpen,
  Monitor,
  Shield,
  Terminal as TerminalIcon,
} from 'lucide-react';
import {
  completePairing,
  getOrCreateIdentity,
  listPairedHosts,
  parsePairingInput,
  type ClientIdentity,
  type PairedHostRecord,
} from './crypto/identity';
import { PocketDeskTransport } from './transport/multiplexer';
import { RemoteDesktopView } from './components/RemoteDesktopView';
import { TerminalView } from './components/TerminalView';
import { FileExplorerView } from './components/FileExplorerView';
import { SystemControlView } from './components/SystemControlView';
import { PairingView } from './components/PairingView';

type Tab = 'desktop' | 'terminal' | 'files' | 'system' | 'pair';

export const App: React.FC = () => {
  const transport = useMemo(() => new PocketDeskTransport(), []);
  const [, forceTick] = useState(0);
  const [tab, setTab] = useState<Tab>('pair');
  const [activeHost, setActiveHost] = useState<PairedHostRecord | null>(null);
  const activeHostRef = useRef<PairedHostRecord | null>(null);
  const [pairingNotice, setPairingNotice] = useState<string | null>(null);
  const [prefillPairUri, setPrefillPairUri] = useState<string>('');

  useEffect(() => {
    activeHostRef.current = activeHost;
  }, [activeHost]);

  useEffect(() => {
    const unsub = transport.subscribeState(() => forceTick((n) => n + 1));

    const hasUrlPairing =
      window.location.hash.includes('pair=') ||
      window.location.hash.includes('data=') ||
      window.location.search.includes('pair=') ||
      window.location.search.includes('data=');

    if (hasUrlPairing) {
      const fullUrl = window.location.href;
      window.history.replaceState(null, '', window.location.pathname);
      (async () => {
        try {
          const parsed = parsePairingInput(fullUrl);
          const identity = await getOrCreateIdentity();
          if (parsed.pin) {
            setPairingNotice(`QR pairing with ${parsed.payload.host_name}...`);
            const record = await completePairing(
              parsed.payload,
              parsed.pin,
              identity,
              window.location.origin
            );
            setPairingNotice(null);
            setActiveHost(record);
            setTab('desktop');
            transport.connect(record, identity);
          } else {
            setPrefillPairUri(fullUrl);
            setTab('pair');
          }
        } catch (err: any) {
          setPrefillPairUri(fullUrl);
          setPairingNotice(`QR pairing failed: ${err?.message || 'invalid or expired QR'}`);
          setTab('pair');
        }
      })();
    } else {
      // Auto-connect to most recently paired host on launch
      Promise.all([listPairedHosts(), getOrCreateIdentity()]).then(([hosts, identity]) => {
        if (hosts.length > 0) {
          setActiveHost(hosts[0]);
          setTab('desktop');
          transport.connect(hosts[0], identity);
        }
      });
    }

    // Trigger instant handover check when mobile OS switches Wi-Fi <-> 5G/LTE
    const onNetworkChange = () => {
      if (activeHostRef.current) {
        transport.triggerHandoverReconnect();
      }
    };
    window.addEventListener('online', onNetworkChange);
    const navConn = (navigator as any).connection;
    navConn?.addEventListener?.('change', onNetworkChange);

    return () => {
      unsub();
      window.removeEventListener('online', onNetworkChange);
      navConn?.removeEventListener?.('change', onNetworkChange);
    };
  }, [transport]);

  const handleConnectHost = (host: PairedHostRecord, identity: ClientIdentity) => {
    setActiveHost(host);
    setTab('desktop');
    transport.connect(host, identity);
  };

  const connected = transport.state === 'connected';
  const reconnecting = transport.state === 'reconnecting' || transport.state === 'connecting' || transport.state === 'authenticating';

  return (
    <div className="pd-shell">
      {/* Compact Avionics Status Bar */}
      <header className="pd-topbar">
        <div className="pd-brand">
          <span
            className={`pd-status-dot ${
              connected ? 'connected' : reconnecting ? 'reconnecting' : ''
            }`}
          />
          <span>PocketDesk</span>
          {activeHost && (
            <span style={{ color: 'var(--text-secondary)', fontWeight: 400, fontSize: 12 }}>
              // {activeHost.hostName}
            </span>
          )}
        </div>

        <div className="pd-qos-strip">
          {transport.inputRttMs !== null && (
            <span className={`pd-pill ${transport.inputRttMs < 60 ? 'live' : 'warn'}`}>
              {transport.inputRttMs.toFixed(1)} ms
            </span>
          )}
          <span className={`pd-pill ${connected ? 'live' : reconnecting ? 'warn' : ''}`}>
            {connected ? (transport.webrtcActive ? 'P2P+MUX' : 'TLS-MUX') : transport.state.toUpperCase()}
          </span>
        </div>
      </header>

      {(pairingNotice || (transport.statusReason && !connected)) && (
        <div
          style={{
            padding: '5px 14px',
            background: transport.state === 'rejected' ? 'var(--accent-danger-dim)' : 'var(--accent-amber-dim)',
            color: transport.state === 'rejected' ? 'var(--accent-danger)' : 'var(--accent-amber)',
            fontFamily: 'var(--font-mono)',
            fontSize: 11,
            borderBottom: '1px solid var(--border-hairline)',
          }}
        >
          {pairingNotice || transport.statusReason}
        </div>
      )}

      {/* Primary Viewport */}
      <main className="pd-viewport">
        {tab === 'desktop' && <RemoteDesktopView transport={transport} connected={connected} />}
        {tab === 'terminal' && <TerminalView transport={transport} connected={connected} />}
        {tab === 'files' && <FileExplorerView transport={transport} connected={connected} />}
        {tab === 'system' && <SystemControlView transport={transport} connected={connected} />}
        {tab === 'pair' && (
          <PairingView
            onConnectHost={handleConnectHost}
            activeHostId={activeHost?.hostId}
            initialPairUri={prefillPairUri}
          />
        )}
      </main>

      {/* One-Handed Thumb-Zone Bottom Navigation Dock */}
      <nav className="pd-dock" aria-label="Primary remote control tabs">
        {[
          { id: 'desktop' as const, label: 'Desktop', icon: Monitor },
          { id: 'terminal' as const, label: 'Terminal', icon: TerminalIcon },
          { id: 'files' as const, label: 'Files', icon: FolderOpen },
          { id: 'system' as const, label: 'System', icon: Activity },
          { id: 'pair' as const, label: 'Security', icon: Shield },
        ].map((item) => {
          const Icon = item.icon;
          return (
            <button
              key={item.id}
              type="button"
              className={`pd-dock-btn ${tab === item.id ? 'active' : ''}`}
              onClick={() => setTab(item.id)}
            >
              <Icon size={18} />
              <span>{item.label}</span>
            </button>
          );
        })}
      </nav>
    </div>
  );
};
