use chrono::Utc;
use pd_protocol::AuditEventSummary;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

pub struct AuditLog {
    path: PathBuf,
    recent: Mutex<VecDeque<AuditEventSummary>>,
}

impl AuditLog {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut recent = VecDeque::with_capacity(200);
        if path.exists() {
            if let Ok(content) = fs::read_to_string(&path) {
                for line in content.lines().rev().take(200) {
                    if let Ok(ev) = serde_json::from_str::<AuditEventSummary>(line) {
                        recent.push_front(ev);
                    }
                }
            }
        }
        Ok(Self {
            path,
            recent: Mutex::new(recent),
        })
    }

    pub async fn record(
        &self,
        event_type: impl Into<String>,
        peer_ip: impl Into<String>,
        device_id: Option<String>,
        outcome: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let ev = AuditEventSummary {
            timestamp_ms: Utc::now().timestamp_millis(),
            event_type: event_type.into(),
            peer_ip: peer_ip.into(),
            device_id,
            outcome: outcome.into(),
            detail: detail.into(),
        };
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
                let _ = writeln!(file, "{line}");
            }
        }
        let mut recent = self.recent.lock().await;
        if recent.len() >= 200 {
            recent.pop_front();
        }
        recent.push_back(ev);
    }

    pub async fn tail(&self, limit: usize) -> Vec<AuditEventSummary> {
        let recent = self.recent.lock().await;
        recent
            .iter()
            .rev()
            .take(limit.min(200))
            .cloned()
            .collect()
    }
}
