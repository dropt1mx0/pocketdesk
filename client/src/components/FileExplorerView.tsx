import React, { useEffect, useRef, useState } from 'react';
import {
  ArrowUp,
  Download,
  File as FileIcon,
  Folder,
  FolderPlus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Upload,
} from 'lucide-react';
import type {
  DownloadProgress,
  FileEntry,
  PocketDeskTransport,
  UploadProgress,
} from '../transport/multiplexer';

interface Props {
  transport: PocketDeskTransport;
  connected: boolean;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let val = bytes / 1024;
  let u = 0;
  while (val >= 1024 && u < units.length - 1) {
    val /= 1024;
    u++;
  }
  return `${val.toFixed(1)} ${units[u]}`;
}

export const FileExplorerView: React.FC<Props> = ({ transport, connected }) => {
  const [cwd, setCwd] = useState<string>('');
  const [parent, setParent] = useState<string | null>(null);
  const [entries, setEntries] = useState<FileEntry[]>([]);
  const [showHidden, setShowHidden] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [downloads, setDownloads] = useState<Record<string, DownloadProgress>>({});
  const [uploads, setUploads] = useState<Record<string, UploadProgress>>({});
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  const loadDir = (path?: string) => {
    setError(null);
    transport.sendControl({
      type: 'FsReq',
      data: { List: { path: path ?? null, show_hidden: showHidden } },
    });
  };

  useEffect(() => {
    const unsubCtrl = transport.subscribeControl((msg) => {
      if (msg.type === 'FsRes') {
        if (msg.data?.Listing) {
          setCwd(msg.data.Listing.cwd);
          setParent(msg.data.Listing.parent ?? null);
          setEntries(msg.data.Listing.entries);
        } else if (msg.data?.Ok) {
          loadDir(cwd || undefined);
        } else if (msg.data?.Error) {
          setError(msg.data.Error.message);
        } else if (msg.data?.TransferDone) {
          const td = msg.data.TransferDone;
          setUploads((prev) => {
            const existing = prev[td.transfer_id];
            if (!existing) return prev;
            return {
              ...prev,
              [td.transfer_id]: { ...existing, done: true, verified: td.verified },
            };
          });
          loadDir(cwd || undefined);
        }
      }
    });

    const unsubDl = transport.subscribeDownloads((dl) => {
      setDownloads((prev) => ({ ...prev, [dl.transferId]: dl }));
    });

    return () => {
      unsubCtrl();
      unsubDl();
    };
  }, [transport, cwd, showHidden]);

  useEffect(() => {
    if (connected) loadDir();
  }, [connected, showHidden]);

  const handleUploadPick = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const dest = cwd.endsWith('/') ? `${cwd}${file.name}` : `${cwd}/${file.name}`;
    try {
      await transport.uploadFileChunked(file, dest, (p) => {
        setUploads((prev) => ({ ...prev, [p.transferId]: p }));
      });
    } catch (err: any) {
      setError(err?.message || 'Upload failed');
    }
    e.target.value = '';
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', padding: 10, gap: 8 }}>
      {/* Breadcrumb & Actions */}
      <div className="pd-card" style={{ padding: 10, display: 'flex', flexDirection: 'column', gap: 8 }}>
        <div
          style={{
            fontFamily: 'var(--font-mono)',
            fontSize: 12,
            color: 'var(--accent-signal)',
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap',
          }}
        >
          {cwd || '~'}
        </div>

        <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
          <button
            className="pd-btn"
            style={{ minHeight: 40, padding: '0 10px' }}
            disabled={!parent}
            onClick={() => parent && loadDir(parent)}
          >
            <ArrowUp size={15} /> Up
          </button>
          <button
            className="pd-btn"
            style={{ minHeight: 40, padding: '0 10px' }}
            onClick={() => loadDir(cwd || undefined)}
          >
            <RefreshCw size={15} />
          </button>
          <button
            className="pd-btn"
            style={{ minHeight: 40, padding: '0 10px' }}
            onClick={() => fileInputRef.current?.click()}
          >
            <Upload size={15} /> Upload
          </button>
          <input ref={fileInputRef} type="file" hidden onChange={handleUploadPick} />
          <button
            className="pd-btn"
            style={{ minHeight: 40, padding: '0 10px' }}
            onClick={() => {
              const name = window.prompt('New directory name:');
              if (name && !name.includes('/') && !name.includes('..')) {
                const path = cwd.endsWith('/') ? `${cwd}${name}` : `${cwd}/${name}`;
                transport.sendControl({ type: 'FsReq', data: { Mkdir: { path } } });
              }
            }}
          >
            <FolderPlus size={15} /> Folder
          </button>
          <button
            className={`pd-btn ${showHidden ? 'pd-btn-primary' : ''}`}
            style={{ minHeight: 40, padding: '0 10px', fontSize: 11 }}
            onClick={() => setShowHidden((s) => !s)}
          >
            .*
          </button>
        </div>
      </div>

      {error && (
        <div className="pd-card" style={{ borderColor: 'var(--accent-danger)', color: 'var(--accent-danger)', fontSize: 12 }}>
          {error}
        </div>
      )}

      {/* Active Non-Blocking P3 Transfers */}
      {(Object.keys(downloads).length > 0 || Object.keys(uploads).length > 0) && (
        <div className="pd-card" style={{ padding: 10, display: 'flex', flexDirection: 'column', gap: 6, flexShrink: 0 }}>
          {Object.values(downloads).map((d) => {
            const pct = d.totalSize > 0 ? Math.min(100, Math.round((d.receivedBytes / d.totalSize) * 100)) : 100;
            return (
              <div key={d.transferId} style={{ fontSize: 12 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', fontFamily: 'var(--font-mono)' }}>
                  <span>↓ {d.fileName}</span>
                  <span>
                    {pct}% ({formatBytes(d.receivedBytes)} / {formatBytes(d.totalSize)})
                    {d.verified ? ' ✓ SHA256' : ''}
                  </span>
                </div>
                <div style={{ height: 4, background: 'var(--bg-canvas)', borderRadius: 2, marginTop: 4 }}>
                  <div style={{ width: `${pct}%`, height: '100%', background: 'var(--accent-signal)', borderRadius: 2 }} />
                </div>
              </div>
            );
          })}
          {Object.values(uploads).map((u) => {
            const pct = u.totalSize > 0 ? Math.min(100, Math.round((u.sentBytes / u.totalSize) * 100)) : 100;
            return (
              <div key={u.transferId} style={{ fontSize: 12 }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', fontFamily: 'var(--font-mono)' }}>
                  <span>↑ {u.fileName}</span>
                  <span>
                    {pct}% {u.verified ? <ShieldCheck size={12} color="var(--accent-signal)" /> : null}
                  </span>
                </div>
                <div style={{ height: 4, background: 'var(--bg-canvas)', borderRadius: 2, marginTop: 4 }}>
                  <div style={{ width: `${pct}%`, height: '100%', background: 'var(--accent-signal)', borderRadius: 2 }} />
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* Directory List */}
      <div style={{ flex: 1, overflowY: 'auto', display: 'flex', flexDirection: 'column', gap: 6 }}>
        {entries.map((entry) => (
          <div
            key={entry.path}
            className="pd-card"
            onClick={() => entry.is_dir && loadDir(entry.path)}
            style={{
              padding: '10px 12px',
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 10,
              cursor: entry.is_dir ? 'pointer' : 'default',
              minHeight: 52,
            }}
          >
            <div style={{ display: 'flex', alignItems: 'center', gap: 10, minWidth: 0, flex: 1 }}>
              {entry.is_dir ? (
                <Folder size={18} color="var(--accent-signal)" />
              ) : (
                <FileIcon size={18} color="var(--text-secondary)" />
              )}
              <div style={{ minWidth: 0 }}>
                <div
                  style={{
                    fontSize: 13,
                    fontWeight: 500,
                    overflow: 'hidden',
                    textOverflow: 'ellipsis',
                    whiteSpace: 'nowrap',
                  }}
                >
                  {entry.name}
                </div>
                <div style={{ fontFamily: 'var(--font-mono)', fontSize: 10, color: 'var(--text-muted)' }}>
                  {entry.mode_str} · {entry.is_dir ? 'DIR' : formatBytes(entry.size)}
                </div>
              </div>
            </div>

            <div style={{ display: 'flex', gap: 6, flexShrink: 0 }} onClick={(e) => e.stopPropagation()}>
              {!entry.is_dir && (
                <button
                  className="pd-btn"
                  style={{ minHeight: 40, minWidth: 40, padding: '0 10px' }}
                  aria-label={`Download ${entry.name}`}
                  onClick={() => transport.startFileDownload(entry.path, entry.name)}
                >
                  <Download size={15} />
                </button>
              )}
              <button
                className="pd-btn pd-btn-danger"
                style={{ minHeight: 40, minWidth: 40, padding: '0 10px' }}
                aria-label={`Delete ${entry.name}`}
                onClick={() => {
                  if (window.confirm(`Delete ${entry.name}?`)) {
                    transport.sendControl({ type: 'FsReq', data: { Delete: { path: entry.path } } });
                  }
                }}
              >
                <Trash2 size={15} />
              </button>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
};
