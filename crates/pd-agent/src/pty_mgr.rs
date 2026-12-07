use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use bytes::Bytes;
use pd_protocol::{PtyRequest, PtyResponse, PtySessionInfo};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::{RwLock, broadcast};
use uuid::Uuid;

const MAX_SCROLLBACK_BYTES: usize = 256 * 1024;

pub struct PtySession {
    pub id: Uuid,
    pub shell: String,
    pub cols: AtomicU64,
    pub rows: AtomicU64,
    pub alive: AtomicBool,
    pub current_seq: AtomicU64,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    child_pid: Option<u32>,
    ring: Mutex<(usize, VecDeque<(u64, Bytes)>)>,
    tx: broadcast::Sender<(u64, Bytes)>,
}

impl PtySession {
    pub fn info(&self) -> PtySessionInfo {
        PtySessionInfo {
            session_id: self.id,
            shell: self.shell.clone(),
            cols: self.cols.load(Ordering::Relaxed) as u16,
            rows: self.rows.load(Ordering::Relaxed) as u16,
            current_seq: self.current_seq.load(Ordering::Relaxed),
            alive: self.alive.load(Ordering::Relaxed),
        }
    }

    pub fn write_input(&self, data: &[u8]) -> Result<()> {
        let mut w = self.writer.lock().map_err(|_| anyhow::anyhow!("pty writer lock"))?;
        w.write_all(data)?;
        w.flush()?;
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<()> {
        let m = self.master.lock().map_err(|_| anyhow::anyhow!("pty master lock"))?;
        m.resize(PtySize {
            rows: rows.max(4),
            cols: cols.max(10),
            pixel_width: 0,
            pixel_height: 0,
        })?;
        self.cols.store(u64::from(cols), Ordering::Relaxed);
        self.rows.store(u64::from(rows), Ordering::Relaxed);
        Ok(())
    }

    pub fn send_signal(&self, sig: &str) -> Result<()> {
        match sig.to_ascii_uppercase().as_str() {
            "SIGINT" | "INT" => self.write_input(&[0x03]),
            "SIGTSTP" | "TSTP" => self.write_input(&[0x1a]),
            "EOF" | "CTRL_D" => self.write_input(&[0x04]),
            "SIGTERM" | "TERM" => {
                #[cfg(unix)]
                if let Some(pid) = self.child_pid {
                    unsafe {
                        libc::kill(pid as i32, libc::SIGTERM);
                    }
                    return Ok(());
                }
                let mut c = self.child.lock().map_err(|_| anyhow::anyhow!("pty child lock"))?;
                c.kill()?;
                Ok(())
            }
            "SIGKILL" | "KILL" => {
                let mut c = self.child.lock().map_err(|_| anyhow::anyhow!("pty child lock"))?;
                c.kill()?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn replay_since(&self, last_seq: u64) -> Vec<u8> {
        let Ok(ring) = self.ring.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (seq, chunk) in &ring.1 {
            if *seq > last_seq {
                out.extend_from_slice(chunk);
            }
        }
        out
    }

    pub fn subscribe(&self) -> broadcast::Receiver<(u64, Bytes)> {
        self.tx.subscribe()
    }
}

pub struct PtyManager {
    sessions: RwLock<HashMap<Uuid, Arc<PtySession>>>,
}

impl Default for PtyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyManager {
    pub fn new() -> Self {
        Self {
            sessions: RwLock::new(HashMap::new()),
        }
    }

    pub async fn handle_request(
        &self,
        req: PtyRequest,
    ) -> (PtyResponse, Option<Arc<PtySession>>) {
        match req {
            PtyRequest::Open {
                session_id,
                cols,
                rows,
                shell,
            } => {
                if let Some(id) = session_id {
                    if let Some(existing) = self.sessions.read().await.get(&id).cloned() {
                        let _ = existing.resize(cols, rows);
                        let replay = existing.replay_since(0);
                        return (
                            PtyResponse::Opened {
                                session: existing.info(),
                                replay_b64: B64.encode(replay),
                            },
                            Some(existing),
                        );
                    }
                }
                match self.spawn(session_id, cols, rows, shell).await {
                    Ok(sess) => (
                        PtyResponse::Opened {
                            session: sess.info(),
                            replay_b64: String::new(),
                        },
                        Some(sess),
                    ),
                    Err(e) => (
                        PtyResponse::Error {
                            message: e.to_string(),
                        },
                        None,
                    ),
                }
            }
            PtyRequest::Attach {
                session_id,
                last_seq,
                cols,
                rows,
            } => {
                let sess = self.sessions.read().await.get(&session_id).cloned();
                if let Some(s) = sess {
                    let _ = s.resize(cols, rows);
                    let replay = s.replay_since(last_seq);
                    (
                        PtyResponse::Opened {
                            session: s.info(),
                            replay_b64: B64.encode(replay),
                        },
                        Some(s),
                    )
                } else {
                    (
                        PtyResponse::Error {
                            message: format!("PTY session {session_id} not found"),
                        },
                        None,
                    )
                }
            }
            PtyRequest::Resize {
                session_id,
                cols,
                rows,
            } => {
                if let Some(s) = self.sessions.read().await.get(&session_id) {
                    let _ = s.resize(cols, rows);
                    (
                        PtyResponse::Sessions {
                            sessions: self.list_infos().await,
                        },
                        None,
                    )
                } else {
                    (
                        PtyResponse::Error {
                            message: "PTY session not found".into(),
                        },
                        None,
                    )
                }
            }
            PtyRequest::Signal { session_id, signal } => {
                if let Some(s) = self.sessions.read().await.get(&session_id) {
                    if let Err(e) = s.send_signal(&signal) {
                        return (
                            PtyResponse::Error {
                                message: e.to_string(),
                            },
                            None,
                        );
                    }
                    (
                        PtyResponse::Sessions {
                            sessions: self.list_infos().await,
                        },
                        None,
                    )
                } else {
                    (
                        PtyResponse::Error {
                            message: "PTY session not found".into(),
                        },
                        None,
                    )
                }
            }
            PtyRequest::Close { session_id } => {
                if let Some(s) = self.sessions.write().await.remove(&session_id) {
                    let _ = s.send_signal("SIGTERM");
                    s.alive.store(false, Ordering::Relaxed);
                }
                (
                    PtyResponse::Closed {
                        session_id,
                        exit_code: None,
                    },
                    None,
                )
            }
            PtyRequest::List => (
                PtyResponse::Sessions {
                    sessions: self.list_infos().await,
                },
                None,
            ),
        }
    }

    pub async fn write_to(&self, session_id: Uuid, data: &[u8]) -> Result<()> {
        let sess = self
            .sessions
            .read()
            .await
            .get(&session_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown PTY session {session_id}"))?;
        sess.write_input(data)
    }

    pub async fn list_infos(&self) -> Vec<PtySessionInfo> {
        self.sessions
            .read()
            .await
            .values()
            .map(|s| s.info())
            .collect()
    }

    async fn spawn(
        &self,
        requested_id: Option<Uuid>,
        cols: u16,
        rows: u16,
        shell_override: Option<String>,
    ) -> Result<Arc<PtySession>> {
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows: rows.max(4),
            cols: cols.max(10),
            pixel_width: 0,
            pixel_height: 0,
        })?;

        #[cfg(unix)]
        if let Some(fd) = pair.master.as_raw_fd() {
            unsafe {
                let mut tio: libc::termios = std::mem::zeroed();
                if libc::tcgetattr(fd, &mut tio) == 0 {
                    tio.c_iflag |= libc::IUTF8;
                    libc::tcsetattr(fd, libc::TCSANOW, &tio);
                }
            }
        }

        let shell = shell_override.unwrap_or_else(default_shell);
        let mut cmd = CommandBuilder::new(&shell);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        if std::env::var("LANG").map_or(true, |v| v.is_empty() || v == "C" || v == "POSIX") {
            cmd.env("LANG", "C.UTF-8");
        }
        if let Some(home) = std::env::var_os("HOME") {
            cmd.cwd(home);
        }

        let child = pair.slave.spawn_command(cmd)?;
        let child_pid = child.process_id();
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let id = requested_id.unwrap_or_else(Uuid::new_v4);
        let (tx, _) = broadcast::channel(512);

        let session = Arc::new(PtySession {
            id,
            shell,
            cols: AtomicU64::new(u64::from(cols)),
            rows: AtomicU64::new(u64::from(rows)),
            alive: AtomicBool::new(true),
            current_seq: AtomicU64::new(0),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            child_pid,
            ring: Mutex::new((0, VecDeque::new())),
            tx,
        });

        let sess_reader = Arc::clone(&session);
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        sess_reader.alive.store(false, Ordering::Relaxed);
                        break;
                    }
                    Ok(n) => {
                        let chunk = Bytes::copy_from_slice(&buf[..n]);
                        let seq = sess_reader.current_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Ok(mut ring) = sess_reader.ring.lock() {
                            ring.0 += n;
                            ring.1.push_back((seq, chunk.clone()));
                            while ring.0 > MAX_SCROLLBACK_BYTES {
                                if let Some((_, old)) = ring.1.pop_front() {
                                    ring.0 = ring.0.saturating_sub(old.len());
                                } else {
                                    break;
                                }
                            }
                        }
                        let _ = sess_reader.tx.send((seq, chunk));
                    }
                }
            }
        });

        self.sessions.write().await.insert(id, Arc::clone(&session));
        Ok(session)
    }
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        return std::env::var("COMSPEC").unwrap_or_else(|_| "powershell.exe".into());
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into())
    }
}
