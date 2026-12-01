use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Started,
    Spawned,
    Finished,
    Failed,
    Orphaned,
    Timeout,
    Cancelled,
    Skipped,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct StateEvent {
    pub timestamp: DateTime<Utc>,
    pub job_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default)]
    pub attempt: u32,
    pub event: EventKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl StateEvent {
    pub fn new(job: &str, run_id: &str, attempt: u32, event: EventKind) -> Self {
        Self {
            timestamp: Utc::now(),
            job_name: job.to_owned(),
            run_id: Some(run_id.to_owned()),
            attempt,
            event,
            pid: None,
            exit_code: None,
            duration_ms: None,
            error: None,
        }
    }
    fn key(&self) -> String {
        match &self.run_id {
            Some(id) => format!("{id}:{}", self.attempt),
            // Old journals did not identify concurrent attempts reliably.
            None => format!("legacy:{}", self.job_name),
        }
    }
}

pub struct StateManager {
    path: PathBuf,
    max_size: u64,
    pending: Mutex<HashMap<String, StateEvent>>,
}

fn old_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

pub fn read_events(path: &Path) -> Result<Vec<StateEvent>> {
    let mut events = Vec::new();
    for p in [old_path(path), path.to_owned()] {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&p)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("read {}", p.display())),
        };
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "journal must be a regular file: {}",
            p.display()
        );
        // Read bytes rather than UTF-8 lines so a torn multibyte write does not hide later records.
        for (i, line) in BufReader::new(file).split(b'\n').enumerate() {
            let line = line?;
            if line.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            match serde_json::from_slice::<StateEvent>(&line) {
                Ok(event) => events.push(event),
                Err(e) => log::warn!(
                    "Ignoring malformed journal record {}:{}: {e}",
                    p.display(),
                    i + 1
                ),
            }
        }
    }
    Ok(events)
}

impl StateManager {
    pub fn open(path: PathBuf, max_size: u64, recovery_window_hours: u64) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let cutoff = Utc::now() - TimeDelta::hours(recovery_window_hours as i64);
        let mut pending = HashMap::new();
        for event in read_events(&path)? {
            if event.run_id.is_none() && event.timestamp < cutoff {
                continue;
            }
            match event.event {
                EventKind::Started | EventKind::Spawned => {
                    pending.insert(event.key(), event);
                }
                EventKind::Skipped => {}
                _ => {
                    pending.remove(&event.key());
                }
            }
        }
        let manager = Self {
            path,
            max_size,
            pending: Mutex::new(pending),
        };
        // Repair a torn final record by delimiting it before any new append.
        let mut file = manager.open_file()?;
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                file.write_all(b"\n")?;
                file.sync_data()?;
            }
        }
        let orphans: Vec<_> = manager
            .pending
            .lock()
            .expect("state mutex")
            .values()
            .cloned()
            .collect();
        for mut event in orphans {
            event.timestamp = Utc::now();
            event.event = EventKind::Orphaned;
            event.error =
                Some("no terminal event before daemon restart; process status unknown".to_owned());
            log::warn!("Orphaned attempt: {} ({:?})", event.job_name, event.run_id);
            manager.append(event)?;
        }
        Ok(manager)
    }

    fn open_file(&self) -> Result<File> {
        OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
            .with_context(|| format!("open journal {}", self.path.display()))
            .and_then(|f| {
                anyhow::ensure!(f.metadata()?.is_file(), "journal must be a regular file");
                Ok(f)
            })
    }

    pub fn append(&self, event: StateEvent) -> Result<()> {
        let mut pending = self.pending.lock().expect("state mutex");
        // Keep all outstanding starts recoverable even when the soft size limit is exceeded.
        if pending.is_empty() && self.path.metadata().map(|m| m.len()).unwrap_or(0) >= self.max_size
        {
            std::fs::rename(&self.path, old_path(&self.path))?;
            // Persist the directory entry where supported on Linux.
            let dir = self
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            File::open(dir)?.sync_all()?;
        }
        let mut file = self.open_file()?;
        let mut line = serde_json::to_vec(&event)?;
        line.push(b'\n');
        file.write_all(&line)?;
        file.sync_data()?;
        match event.event {
            EventKind::Started | EventKind::Spawned => {
                pending.insert(event.key(), event);
            }
            EventKind::Skipped => {}
            _ => {
                pending.remove(&event.key());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rotation_preserves_parallel_attempts_and_recovery_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.jsonl");
        let state = StateManager::open(path.clone(), 1, 1).unwrap();
        for id in ["a", "b"] {
            state
                .append(StateEvent::new("same", id, 0, EventKind::Started))
                .unwrap();
        }
        state
            .append(StateEvent::new("same", "a", 0, EventKind::Finished))
            .unwrap();
        assert!(!old_path(&path).exists());
        drop(state);
        drop(StateManager::open(path.clone(), 1, 1).unwrap());
        drop(StateManager::open(path.clone(), 1, 1).unwrap());
        let events = read_events(&path).unwrap();
        let orphans: Vec<_> = events
            .iter()
            .filter(|e| e.event == EventKind::Orphaned)
            .collect();
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].run_id.as_deref(), Some("b"));
        let state = StateManager::open(path.clone(), 1, 1).unwrap();
        state
            .append(StateEvent::new("same", "c", 0, EventKind::Started))
            .unwrap();
        assert!(old_path(&path).exists());
    }
    #[test]
    fn torn_tail_does_not_consume_new_records() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.jsonl");
        std::fs::write(&path, b"{\xff").unwrap();
        let state = StateManager::open(path.clone(), 100000, 1).unwrap();
        state
            .append(StateEvent::new("test", "run", 0, EventKind::Started))
            .unwrap();
        assert_eq!(read_events(&path).unwrap().len(), 1);
    }
    #[test]
    fn old_active_record_is_not_limited_by_legacy_window() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.jsonl");
        let mut e = StateEvent::new("test", "run", 0, EventKind::Started);
        e.timestamp -= TimeDelta::days(2);
        std::fs::write(
            old_path(&path),
            format!("{}\n", serde_json::to_string(&e).unwrap()),
        )
        .unwrap();
        drop(StateManager::open(path.clone(), 100000, 1).unwrap());
        assert_eq!(
            read_events(&path).unwrap().last().unwrap().event,
            EventKind::Orphaned
        );
    }
}
