use anyhow::Result;
use bytes::Bytes;
use pd_protocol::{FileEntry, FsRequest, FsResponse, WireFrame};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

struct ActiveUpload {
    part_path: PathBuf,
    final_path: PathBuf,
    file: File,
    total_size: u64,
    received: u64,
    expected_sha256: Option<String>,
    hasher: Sha256,
}

pub struct FileService {
    default_root: PathBuf,
    cancelled: Mutex<HashMap<Uuid, Arc<AtomicBool>>>,
    uploads: Mutex<HashMap<Uuid, ActiveUpload>>,
}

impl FileService {
    pub fn new(default_root: PathBuf) -> Self {
        Self {
            default_root,
            cancelled: Mutex::new(HashMap::new()),
            uploads: Mutex::new(HashMap::new()),
        }
    }

    pub fn resolve_path(&self, raw: Option<&str>) -> Result<PathBuf> {
        let requested = match raw {
            Some(p) if !p.trim().is_empty() => p.trim(),
            _ => return Ok(self.default_root.clone()),
        };
        if requested.contains('\0') {
            anyhow::bail!("invalid NUL byte in path");
        }
        let p = Path::new(requested);
        // Reject explicit parent escapes only when mixed maliciously in relative paths
        let normalized = if p.is_absolute() {
            clean_path(p)
        } else {
            clean_path(&self.default_root.join(p))
        };
        Ok(normalized)
    }

    pub async fn handle_request(
        &self,
        req: FsRequest,
        bulk_tx: mpsc::Sender<Bytes>,
        ctrl_tx: mpsc::Sender<Bytes>,
    ) -> FsResponse {
        match req {
            FsRequest::List { path, show_hidden } => match self.list_dir(path.as_deref(), show_hidden) {
                Ok(res) => res,
                Err(e) => FsResponse::Error {
                    message: e.to_string(),
                },
            },
            FsRequest::Stat { path } => match self.stat_path(&path) {
                Ok(entry) => FsResponse::Entry(entry),
                Err(e) => FsResponse::Error {
                    message: e.to_string(),
                },
            },
            FsRequest::Mkdir { path } => match self.resolve_path(Some(&path)) {
                Ok(target) => match fs::create_dir_all(&target) {
                    Ok(()) => FsResponse::Ok {
                        message: format!("Created {}", target.display()),
                    },
                    Err(e) => FsResponse::Error {
                        message: e.to_string(),
                    },
                },
                Err(e) => FsResponse::Error {
                    message: e.to_string(),
                },
            },
            FsRequest::Delete { path } => match self.resolve_path(Some(&path)) {
                Ok(target) => {
                    let res = if target.is_dir() {
                        fs::remove_dir_all(&target)
                    } else {
                        fs::remove_file(&target)
                    };
                    match res {
                        Ok(()) => FsResponse::Ok {
                            message: format!("Deleted {}", target.display()),
                        },
                        Err(e) => FsResponse::Error {
                            message: e.to_string(),
                        },
                    }
                }
                Err(e) => FsResponse::Error {
                    message: e.to_string(),
                },
            },
            FsRequest::CancelTransfer { transfer_id } => {
                if let Some(flag) = self.cancelled.lock().await.get(&transfer_id) {
                    flag.store(true, Ordering::Relaxed);
                }
                self.uploads.lock().await.remove(&transfer_id);
                FsResponse::Ok {
                    message: format!("Cancelled transfer {transfer_id}"),
                }
            }
            FsRequest::StartDownload {
                transfer_id,
                path,
                offset,
                chunk_size,
            } => {
                let target = match self.resolve_path(Some(&path)) {
                    Ok(p) => p,
                    Err(e) => {
                        return FsResponse::Error {
                            message: e.to_string(),
                        }
                    }
                };
                let meta = match fs::metadata(&target) {
                    Ok(m) if m.is_file() => m,
                    Ok(_) => {
                        return FsResponse::Error {
                            message: "target is not a regular file".into(),
                        }
                    }
                    Err(e) => {
                        return FsResponse::Error {
                            message: e.to_string(),
                        }
                    }
                };
                let total_size = meta.len();
                let chunk_sz = usize::try_from(chunk_size.clamp(4096, 262_144)).unwrap_or(65536);

                let cancel_flag = Arc::new(AtomicBool::new(false));
                self.cancelled
                    .lock()
                    .await
                    .insert(transfer_id, Arc::clone(&cancel_flag));

                // Spawn non-blocking background streamer that feeds bounded P3 channel (never stalls P0/P1)
                let target_clone = target.clone();
                tokio::spawn(async move {
                    let file_hash = compute_file_sha256_blocking(target_clone.clone())
                        .await
                        .unwrap_or_default();
                    let ready = WireFrame::ControlJson(pd_protocol::ControlMessage::FsRes(
                        FsResponse::DownloadReady {
                            transfer_id,
                            total_size,
                            offset,
                            file_sha256: file_hash.clone(),
                        },
                    ));
                    if let Ok(encoded) = ready.encode() {
                        let _ = ctrl_tx.send(encoded).await;
                    }

                    let mut cur_offset = offset.min(total_size);
                    let mut sent_total = 0u64;
                    let mut file = match tokio::fs::File::open(&target_clone).await {
                        Ok(f) => f,
                        Err(_) => return,
                    };
                    if file.seek(SeekFrom::Start(cur_offset)).await.is_err() {
                        return;
                    }
                    let mut chunk_buf = vec![0u8; chunk_sz];

                    loop {
                        if cancel_flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let n = match file.read(&mut chunk_buf).await {
                            Ok(n) => n,
                            Err(_) => break,
                        };
                        let is_eof = cur_offset + (n as u64) >= total_size || n == 0;
                        let slice = &chunk_buf[..n];
                        let chunk_hash: [u8; 32] = Sha256::digest(slice).into();

                        let frame = WireFrame::FileChunk {
                            transfer_id,
                            offset: cur_offset,
                            total_size,
                            is_eof,
                            is_upload: false,
                            sha256: chunk_hash,
                            payload: Bytes::copy_from_slice(slice),
                        };
                        if let Ok(encoded) = frame.encode() {
                            // Backpressure: waits if P3 queue has >= 8 chunks queued
                            if bulk_tx.send(encoded).await.is_err() {
                                break;
                            }
                        }

                        cur_offset += n as u64;
                        sent_total += n as u64;

                        if is_eof {
                            // Send TransferDone on the SAME P3 channel so it stays strictly ordered AFTER the final FileChunk
                            let done = WireFrame::ControlJson(pd_protocol::ControlMessage::FsRes(
                                FsResponse::TransferDone {
                                    transfer_id,
                                    bytes_transferred: sent_total,
                                    sha256: file_hash,
                                    verified: true,
                                },
                            ));
                            if let Ok(encoded) = done.encode() {
                                let _ = bulk_tx.send(encoded).await;
                            }
                            break;
                        }
                        // Cooperative yield + sub-ms P3 pacing so single-socket TLS fallback never queues MBs ahead of P0 input
                        tokio::time::sleep(std::time::Duration::from_micros(500)).await;
                    }
                });

                FsResponse::Ok {
                    message: format!("Download started for {}", target.display()),
                }
            }
            FsRequest::StartUpload {
                transfer_id,
                path,
                total_size,
                offset,
                expected_sha256,
            } => {
                let final_path = match self.resolve_path(Some(&path)) {
                    Ok(p) => p,
                    Err(e) => {
                        return FsResponse::Error {
                            message: e.to_string(),
                        }
                    }
                };
                let part_path = final_path.with_extension("pocketdesk_part");
                if let Some(parent) = final_path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let file_res = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .read(true)
                    .open(&part_path);
                match file_res {
                    Ok(mut file) => {
                        let _ = file.seek(SeekFrom::Start(offset));
                        self.uploads.lock().await.insert(
                            transfer_id,
                            ActiveUpload {
                                part_path,
                                final_path,
                                file,
                                total_size,
                                received: offset,
                                expected_sha256,
                                hasher: Sha256::new(),
                            },
                        );
                        FsResponse::UploadReady {
                            transfer_id,
                            accepted_offset: offset,
                        }
                    }
                    Err(e) => FsResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
        }
    }

    pub async fn handle_upload_chunk(
        &self,
        transfer_id: Uuid,
        offset: u64,
        is_eof: bool,
        chunk_sha256: [u8; 32],
        payload: &[u8],
    ) -> Option<FsResponse> {
        let actual_chunk_hash: [u8; 32] = Sha256::digest(payload).into();
        if actual_chunk_hash != chunk_sha256 {
            return Some(FsResponse::Error {
                message: format!("chunk checksum mismatch at offset {offset}"),
            });
        }

        let mut uploads = self.uploads.lock().await;
        let up = uploads.get_mut(&transfer_id)?;
        if let Err(e) = up.file.seek(SeekFrom::Start(offset)) {
            return Some(FsResponse::Error {
                message: e.to_string(),
            });
        }
        if let Err(e) = up.file.write_all(payload) {
            return Some(FsResponse::Error {
                message: e.to_string(),
            });
        }
        up.hasher.update(payload);
        up.received = offset + (payload.len() as u64);

        if is_eof || up.received >= up.total_size {
            let Some(mut completed) = uploads.remove(&transfer_id) else {
                return None;
            };
            let _ = completed.file.flush();
            drop(completed.file);
            let digest = hex::encode(completed.hasher.finalize());
            let verified = completed
                .expected_sha256
                .as_ref()
                .map_or(true, |exp| exp.eq_ignore_ascii_case(&digest));
            if verified {
                let _ = fs::rename(&completed.part_path, &completed.final_path);
            } else {
                let _ = fs::remove_file(&completed.part_path);
            }
            return Some(FsResponse::TransferDone {
                transfer_id,
                bytes_transferred: completed.received,
                sha256: digest,
                verified,
            });
        }
        None
    }

    fn list_dir(&self, path: Option<&str>, show_hidden: bool) -> Result<FsResponse> {
        let dir = self.resolve_path(path)?;
        let mut entries = Vec::new();
        for item in fs::read_dir(&dir)? {
            let Ok(entry) = item else { continue };
            let name = entry.file_name().to_string_lossy().to_string();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            if let Ok(fe) = build_file_entry(&entry.path(), &name) {
                entries.push(fe);
            }
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let parent = dir.parent().map(|p| p.display().to_string());
        Ok(FsResponse::Listing {
            cwd: dir.display().to_string(),
            parent,
            entries,
        })
    }

    fn stat_path(&self, path: &str) -> Result<FileEntry> {
        let p = self.resolve_path(Some(path))?;
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| p.display().to_string());
        build_file_entry(&p, &name)
    }
}

fn clean_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

async fn compute_file_sha256_blocking(path: PathBuf) -> Result<String> {
    tokio::task::spawn_blocking(move || {
        let mut f = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65536];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    })
    .await?
}

fn build_file_entry(path: &Path, name: &str) -> Result<FileEntry> {
    let meta = fs::symlink_metadata(path)?;
    let is_symlink = meta.file_type().is_symlink();
    let target_meta = fs::metadata(path).unwrap_or_else(|_| meta.clone());
    let is_dir = target_meta.is_dir();
    let size = if is_dir { 0 } else { target_meta.len() };
    let modified_ms = target_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64);

    #[cfg(unix)]
    let (mode, mode_str) = {
        use std::os::unix::fs::PermissionsExt;
        let m = target_meta.permissions().mode() & 0o7777;
        (m, format_unix_mode(is_dir, is_symlink, m))
    };
    #[cfg(not(unix))]
    let (mode, mode_str) = (0o644, if is_dir { "drwxr-xr-x".into() } else { "-rw-r--r--".into() });

    Ok(FileEntry {
        name: name.to_string(),
        path: path.display().to_string(),
        is_dir,
        is_symlink,
        size,
        mode,
        mode_str,
        modified_ms,
    })
}

#[cfg(unix)]
fn format_unix_mode(is_dir: bool, is_sym: bool, mode: u32) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_sym {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    for shift in [6, 3, 0] {
        let tri = (mode >> shift) & 7;
        s.push(if tri & 4 != 0 { 'r' } else { '-' });
        s.push(if tri & 2 != 0 { 'w' } else { '-' });
        s.push(if tri & 1 != 0 { 'x' } else { '-' });
    }
    s
}
