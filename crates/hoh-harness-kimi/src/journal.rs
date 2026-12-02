//! Kimi ACP versions that return end_turn on provider failures still record the outcome
//! in the native main agent's journal. Read only terminal records from this prompt.

use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use rustix::fs::OFlags;
use serde_json::Value;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
use tokio::time::timeout;

const TAIL_BYTES: u64 = 64 * 1024;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
pub(crate) const JOURNAL_TIMEOUT: Duration = Duration::from_millis(250);

pub(crate) struct Journal {
    path: PathBuf,
}

impl Journal {
    pub(crate) async fn find(home: &Path, native_id: &str) -> Option<Self> {
        timeout(JOURNAL_TIMEOUT, Self::discover(home, native_id))
            .await
            .ok()
            .flatten()
    }

    async fn discover(home: &Path, native_id: &str) -> Option<Self> {
        if native_id.is_empty()
            || native_id.len() > 128
            || !native_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        {
            return None;
        }
        let sessions = fs::canonicalize(home.join("sessions")).await.ok()?;
        let mut entries = fs::read_dir(&sessions).await.ok()?;
        while let Some(entry) = entries.next_entry().await.ok()? {
            if !entry.file_type().await.ok()?.is_dir() {
                continue;
            }
            let agent = entry.path().join(native_id).join("agents/main");
            if fs::canonicalize(&agent).await.ok().as_ref() == Some(&agent) {
                return Some(Self {
                    path: agent.join("wire.jsonl"),
                });
            }
        }
        None
    }

    pub(crate) async fn size(&self) -> u64 {
        fs::symlink_metadata(&self.path)
            .await
            .map_or(0, |meta| meta.len())
    }

    pub(crate) async fn outcome(
        &self,
        offset: u64,
        started_at: i64,
        ended_at: i64,
    ) -> Option<Value> {
        // Kimi queues its journal append before sending its ACP reply. Give the pending
        // write a short chance to become visible without stalling normal tool output.
        for delay in [0, 15, 35, 75] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if let Some(event) = self.read_outcome(offset, started_at, ended_at).await {
                return Some(event);
            }
        }
        None
    }

    async fn read_outcome(&self, offset: u64, started_at: i64, ended_at: i64) -> Option<Value> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
        #[cfg(windows)]
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let mut file = options.open(&self.path).await.ok()?;
        #[cfg(windows)]
        if file.metadata().await.ok()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        let meta = file.metadata().await.ok()?;
        if !meta.is_file() {
            return None;
        }
        let len = meta.len();
        let checkpoint = if offset > len { 0 } else { offset };
        let start = checkpoint.max(len.saturating_sub(TAIL_BYTES));
        file.seek(SeekFrom::Start(start)).await.ok()?;
        let mut bytes = Vec::new();
        file.take(len - start).read_to_end(&mut bytes).await.ok()?;
        // The trimmed tail or a concurrent append may start or end in the middle of a record.
        let lines = bytes.split_inclusive(|byte| *byte == b'\n');
        lines
            .filter(|line| line.starts_with(b"{\"type\":\"turn.ended\"") && line.ends_with(b"\n"))
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find(|event| {
                event["agentId"] == "main"
                    && event["time"]
                        .as_i64()
                        .zip(event["durationMs"].as_i64())
                        .is_some_and(|(time, duration)| {
                            duration >= 0
                                && time <= ended_at
                                && time.saturating_sub(duration) >= started_at
                        })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::quota_failure;
    use tokio::io::AsyncWriteExt;

    fn terminal_record(
        turn_id: u32,
        agent: &str,
        time: i64,
        duration: i64,
        reason: &str,
    ) -> String {
        format!(
            r#"{{"type":"turn.ended","turnId":{turn_id},"agentId":"{agent}","time":{time},"durationMs":{duration},"reason":"{reason}","error":{{"code":"provider.overloaded","message":"upstream overloaded","retryable":true}}}}"#
        )
    }

    async fn journal_file() -> (tempfile::TempDir, PathBuf, Journal) {
        let home = tempfile::tempdir().unwrap();
        let agent = home
            .path()
            .join("sessions/wd_project/session_test/agents/main");
        fs::create_dir_all(&agent).await.unwrap();
        let path = agent.join("wire.jsonl");
        let journal = Journal::find(home.path(), "session_test").await.unwrap();
        (home, path, journal)
    }

    #[tokio::test]
    async fn journal_outcome_waits_for_a_complete_current_line_and_ignores_prior_failure() {
        let (_home, path, journal) = journal_file().await;
        let past = terminal_record(1, "main", 980, 20, "failed");
        fs::write(&path, format!("{past}\n")).await.unwrap();
        let before_success = journal.size().await;
        let success = terminal_record(2, "main", 1_040, 30, "completed");
        let mut file = OpenOptions::new().append(true).open(path).await.unwrap();
        file.write_all(format!("{success}\n").as_bytes())
            .await
            .unwrap();
        file.flush().await.unwrap();
        let completed = journal.outcome(before_success, 1_000, 1_050).await.unwrap();
        assert_eq!(completed["turnId"], 2);
        assert_eq!(completed["reason"], "completed");

        let offset = journal.size().await;
        let failed = terminal_record(3, "main", 1_110, 30, "failed");
        let (prefix, suffix) = failed.split_at(failed.len() / 2);
        file.write_all(prefix.as_bytes()).await.unwrap();
        file.flush().await.unwrap();
        assert!(journal.read_outcome(offset, 1_060, 1_120).await.is_none());
        file.write_all(format!("{suffix}\n").as_bytes())
            .await
            .unwrap();
        file.flush().await.unwrap();
        let event = journal.outcome(offset, 1_060, 1_120).await.unwrap();
        assert_eq!(event["turnId"], 3);
        assert_eq!(event["reason"], "failed");
        assert_eq!(event["error"]["code"], "provider.overloaded");
        assert_eq!(event["error"]["retryable"], true);
    }

    #[tokio::test]
    async fn journal_outcome_skips_other_agents_and_records_outside_the_prompt_window() {
        let (_home, path, journal) = journal_file().await;
        let candidates = [
            terminal_record(1, "main", 1_070, 30, "failed"),
            terminal_record(2, "main", 1_085, -1, "failed"),
            terminal_record(3, "worker", 1_090, 10, "failed"),
            terminal_record(4, "main", 1_150, 30, "failed"),
            terminal_record(5, "main", 1_100, 30, "completed"),
        ];
        fs::write(&path, candidates.join("\n") + "\n")
            .await
            .unwrap();
        let event = journal.outcome(0, 1_060, 1_120).await.unwrap();
        assert_eq!(event["turnId"], 5);
        assert_eq!(event["reason"], "completed");
    }

    #[tokio::test]
    async fn journal_outcome_reads_a_current_record_after_the_file_shrinks() {
        let (_home, path, journal) = journal_file().await;
        fs::write(&path, b"old journal line\n".repeat(128))
            .await
            .unwrap();
        let prior_size = journal.size().await;
        let record = terminal_record(7, "main", 1_100, 30, "completed");
        fs::write(&path, record + "\n").await.unwrap();
        assert!(journal.size().await < prior_size);
        let event = journal.outcome(prior_size, 1_060, 1_120).await.unwrap();
        assert_eq!(event["turnId"], 7);
    }

    #[test]
    fn journal_discovery_times_out_when_filesystem_work_is_stalled() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let home = tempfile::tempdir().unwrap();
            fs::create_dir_all(
                home.path()
                    .join("sessions/wd_project/session_test/agents/main"),
            )
            .await
            .unwrap();
            let (ready, occupied) = tokio::sync::oneshot::channel();
            let (release, blocked) = std::sync::mpsc::channel();
            let worker = tokio::task::spawn_blocking(move || {
                ready.send(()).unwrap();
                blocked.recv().unwrap();
            });
            occupied.await.unwrap();
            let result = timeout(
                Duration::from_secs(2),
                Journal::find(home.path(), "session_test"),
            )
            .await;
            release.send(()).unwrap();
            worker.await.unwrap();
            assert!(matches!(result, Ok(None)));
        });
    }

    #[tokio::test]
    async fn reads_the_current_main_turn_after_kimi_flushes_the_journal() {
        let home = tempfile::tempdir().unwrap();
        let agent = home
            .path()
            .join("sessions/wd_project/session_test/agents/main");
        fs::create_dir_all(&agent).await.unwrap();
        let path = agent.join("wire.jsonl");
        let failed = r#"{"type":"turn.ended","agentId":"main","turnId":1,"reason":"failed","error":{"code":"provider.api_error","name":"APIProviderQuotaExhaustedError","message":"You've reached your 5-hour usage limit.","details":{"statusCode":429}},"durationMs":20,"time":1020}"#;
        fs::write(&path, format!("{failed}\n")).await.unwrap();
        let journal = Journal::find(home.path(), "session_test").await.unwrap();
        let offset = journal.size().await;
        assert!(journal.read_outcome(offset, 1000, 1030).await.is_none());
        let append = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let mut file = OpenOptions::new().append(true).open(path).await.unwrap();
            let subagent = failed
                .replace("\"main\"", "\"subagent\"")
                .replace("1020", "1050");
            let current = failed.replace("1020", "1060");
            file.write_all(format!("{subagent}\n{current}\n").as_bytes())
                .await
                .unwrap();
            file.flush().await.unwrap();
        });
        let event = journal.outcome(offset, 1030, 1070).await.unwrap();
        assert_eq!(event["time"], 1060);
        assert_eq!(
            quota_failure(&event["error"], true).unwrap().0.code,
            "kimi-usage-limit"
        );
        append.await.unwrap();
    }
}
