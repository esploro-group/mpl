//! Local JSONL audit storage and optional collector output.

use std::{
    collections::VecDeque,
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime},
};

use chrono::{DateTime, NaiveDateTime, Utc};
use tracing::warn;
use uuid::Uuid;

use crate::{
    config::{AuditConfig, AuditExport},
    qom_recorder::QomEvent,
};

const ACTIVE: &str = "qom_events.jsonl";
const ARCHIVE_TIME: &str = "%Y%m%dT%H%M%S%9fZ";

pub(crate) struct AuditLog {
    dir: PathBuf,
    config: AuditConfig,
    // Serialize maintenance and writes even if the requesting task is cancelled.
    disk: Mutex<()>,
    failures: AtomicU64,
}

impl AuditLog {
    pub(crate) fn new(dir: PathBuf, config: AuditConfig) -> Self {
        Self {
            dir,
            config,
            disk: Mutex::new(()),
            failures: AtomicU64::new(0),
        }
    }

    pub(crate) fn write_failures(&self) -> u64 {
        self.failures.load(Ordering::Relaxed)
    }

    fn write_failed(&self, sink: &str, error: impl std::fmt::Display) {
        self.failures.fetch_add(1, Ordering::Relaxed);
        warn!(sink, %error, "Failed to write QoM audit event");
    }

    pub(crate) async fn record(self: Arc<Self>, event: QomEvent) {
        let log = self.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || log.write(&event)).await {
            self.write_failed("worker", error);
        }
    }

    fn write(&self, event: &QomEvent) {
        let mut line = match serde_json::to_vec(event) {
            Ok(line) => line,
            Err(error) => {
                self.write_failed("serialization", error);
                return;
            }
        };
        line.push(b'\n');

        let _disk = self.disk.lock().expect("QoM audit lock poisoned");
        let max_bytes = u64::from(self.config.max_file_mb) * 1024 * 1024;
        if let Err(error) = self.append(&line, max_bytes, SystemTime::now()) {
            self.write_failed("file", error);
        }

        // Export is independent of the local file so a full disk does not stop delivery.
        let result = match self.config.export {
            AuditExport::Off => return,
            AuditExport::Stdout => write_line(io::stdout().lock(), &line),
            AuditExport::Stderr => write_line(io::stderr().lock(), &line),
        };
        if let Err(error) = result {
            self.write_failed("export", error);
        }
    }

    fn append(&self, line: &[u8], max_bytes: u64, now: SystemTime) -> io::Result<()> {
        let active = self.dir.join(ACTIVE);
        match fs::symlink_metadata(&active) {
            Ok(metadata) => {
                if !metadata.is_file() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "audit path is not a regular file",
                    ));
                }
                let last_write = metadata.modified()?;
                let now = DateTime::<Utc>::from(now);
                let previous_day =
                    DateTime::<Utc>::from(last_write).date_naive() < now.date_naive();
                let exceeds_limit =
                    max_bytes > 0 && metadata.len().saturating_add(line.len() as u64) > max_bytes;
                if metadata.len() > 0
                    && (exceeds_limit || (self.retention().is_some() && previous_day))
                {
                    let archive = format!(
                        "qom_events-{}-{}.jsonl",
                        now.format(ARCHIVE_TIME),
                        Uuid::new_v4()
                    );
                    fs::rename(&active, self.dir.join(archive))?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let mut file = OpenOptions::new().create(true).append(true).open(active)?;
        let length = file.metadata()?.len();
        if let Err(error) = file.write_all(line) {
            if let Err(rollback) = file.set_len(length) {
                warn!(%rollback, "Failed to roll back partial QoM audit write");
            }
            return Err(error);
        }
        Ok(())
    }

    fn retention(&self) -> Option<Duration> {
        self.config
            .retention_days
            .filter(|&days| days > 0)
            .map(|days| Duration::from_secs(u64::from(days) * 86_400))
    }

    fn archives(&self) -> io::Result<Vec<PathBuf>> {
        let mut archives = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && is_archive(&entry.path()) {
                archives.push(entry.path());
            }
        }
        archives.sort_unstable();
        Ok(archives)
    }

    fn prune(&self, now: SystemTime) -> io::Result<()> {
        let Some(retention) = self.retention() else {
            return Ok(());
        };
        let mut paths = self.archives()?;
        paths.push(self.dir.join(ACTIVE));
        for path in paths {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if metadata.is_file()
                && now
                    .duration_since(metadata.modified()?)
                    .is_ok_and(|age| age >= retention)
            {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    fn prune_and_warn(&self) {
        if let Err(error) = self.prune(SystemTime::now()) {
            warn!(%error, "Failed to expire QoM audit logs");
        }
    }

    pub(crate) async fn expire(self: Arc<Self>) {
        if let Err(error) = tokio::task::spawn_blocking(move || {
            let _disk = self.disk.lock().expect("QoM audit lock poisoned");
            self.prune_and_warn();
        })
        .await
        {
            warn!(%error, "QoM audit retention worker failed");
        }
    }

    pub(crate) async fn load(self: Arc<Self>, limit: usize) -> anyhow::Result<VecDeque<QomEvent>> {
        Ok(tokio::task::spawn_blocking(move || {
            let _disk = self.disk.lock().expect("QoM audit lock poisoned");
            self.prune_and_warn();
            self.read_recent(limit)
        })
        .await??)
    }

    fn read_recent(&self, limit: usize) -> io::Result<VecDeque<QomEvent>> {
        let mut events = VecDeque::new();
        if limit == 0 {
            return Ok(events);
        }
        let mut paths = self.archives()?;
        paths.push(self.dir.join(ACTIVE));
        for path in paths.into_iter().rev() {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if !metadata.is_file() {
                continue;
            }
            let mut segment = VecDeque::new();
            let remaining = limit - events.len();
            for line in BufReader::new(fs::File::open(path)?).split(b'\n') {
                if let Ok(event) = serde_json::from_slice::<QomEvent>(&line?) {
                    if segment.len() == remaining {
                        segment.pop_front();
                    }
                    segment.push_back(event);
                }
            }
            segment.append(&mut events);
            events = segment;
            if events.len() == limit {
                break;
            }
        }
        Ok(events)
    }
}

fn is_archive(path: &Path) -> bool {
    let Some(name) = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("qom_events-"))
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return false;
    };
    let Some((timestamp, id)) = name.split_once('-') else {
        return false;
    };
    NaiveDateTime::parse_from_str(timestamp, ARCHIVE_TIME).is_ok() && Uuid::parse_str(id).is_ok()
}

fn write_line(mut stream: impl Write, line: &[u8]) -> io::Result<()> {
    stream.write_all(line)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qom_recorder::{QomRecorder, QomRecorderConfig, QomScores};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("mpl-audit-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn line(id: &str) -> Vec<u8> {
        let event = QomEvent {
            id: id.into(),
            timestamp: Utc::now(),
            stype: "test.audit.v1".into(),
            profile: "test".into(),
            passed: true,
            scores: QomScores::default(),
            failure_reason: None,
            payload_hash: None,
            gate: None,
        };
        let mut line = serde_json::to_vec(&event).unwrap();
        line.push(b'\n');
        line
    }

    #[test]
    fn rotation_keeps_records_and_reload_uses_recent_window() {
        let dir = TempDir::new();
        let now = SystemTime::now();
        let log = AuditLog::new(dir.0.clone(), AuditConfig::default());
        for (second, id) in ["first", "second", "third"].into_iter().enumerate() {
            let line = line(id);
            log.append(
                &line,
                line.len() as u64,
                now + Duration::from_secs(second as u64),
            )
            .unwrap();
        }
        assert_eq!(log.archives().unwrap().len(), 2);
        let restarted = AuditLog::new(dir.0.clone(), AuditConfig::default());
        let ids: Vec<_> = restarted
            .read_recent(2)
            .unwrap()
            .into_iter()
            .map(|event| event.id)
            .collect();
        assert_eq!(ids, ["second", "third"]);
    }

    #[test]
    fn retention_removes_only_expired_audit_files() {
        let dir = TempDir::new();
        let log = AuditLog::new(
            dir.0.clone(),
            AuditConfig {
                retention_days: Some(1),
                ..Default::default()
            },
        );
        let now = SystemTime::now();
        let line = line("old");
        log.append(&line, 1, now).unwrap();
        log.append(&line, 1, now).unwrap();
        let archive = log.archives().unwrap().pop().unwrap();
        let unrelated = dir.0.join("qom_events-manual.jsonl");
        fs::write(&unrelated, b"keep").unwrap();
        log.prune(now).unwrap();
        assert!(archive.exists());
        assert!(dir.0.join(ACTIVE).exists());
        log.prune(now + Duration::from_secs(172_800)).unwrap();
        assert!(!archive.exists());
        assert!(!dir.0.join(ACTIVE).exists());
        assert!(unrelated.exists());
    }

    #[tokio::test]
    async fn failed_file_write_is_counted_without_losing_in_memory_event() {
        let dir = TempDir::new();
        fs::create_dir(dir.0.join(ACTIVE)).unwrap();
        let recorder = QomRecorder::new(QomRecorderConfig {
            data_dir: dir.0.clone(),
            ..Default::default()
        });
        let event = serde_json::from_slice(&line("event")).unwrap();
        recorder.record_event(event).await;
        assert_eq!(recorder.audit_write_failures(), 1);
        assert_eq!(recorder.get_events(1).await[0].id, "event");
    }
}
