//! The sessions of agents that have no command to list them (Codex,
//! Antigravity, pi). Their hooks keep one small file a pane, next to aq's
//! socket, so a session is known even when aq starts after it.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::AgentKind;

/// What a session is doing, as its hooks last said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Started, and not given a prompt yet.
    New,
    /// In a turn.
    Busy,
    /// Its turn ended: it waits for you.
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub agent: AgentKind,
    pub session_id: String,
    /// The session's transcript, if its hooks gave one.
    pub transcript: Option<PathBuf>,
    pub cwd: PathBuf,
    /// The agent's process.
    pub pid: u32,
    /// The tmux pane it runs in, like `%54`.
    pub pane: String,
    pub state: State,
}

/// Where the records are kept: a folder beside aq's socket.
pub fn dir() -> PathBuf {
    dir_beside(&crate::config::paths().socket)
}

/// The records' folder for the aq that listens on `socket`.
pub fn dir_beside(socket: &Path) -> PathBuf {
    socket
        .parent()
        .unwrap_or(Path::new("/"))
        .join("aq-sessions")
}

fn file_of(dir: &Path, pane: &str) -> PathBuf {
    let name: String = pane.chars().filter(char::is_ascii_alphanumeric).collect();
    dir.join(format!("{name}.json"))
}

/// Saves `record` as its pane's, in place of any older one.
pub fn save(dir: &Path, record: &Record) -> std::io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let file = file_of(dir, &record.pane);
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(record)?)?;
    std::fs::rename(tmp, file)
}

/// The record of the session in `pane`.
pub fn load(dir: &Path, pane: &str) -> Option<Record> {
    let text = std::fs::read_to_string(file_of(dir, pane)).ok()?;
    serde_json::from_str(&text).ok()
}

/// Forgets the session in `pane`.
pub fn forget(dir: &Path, pane: &str) {
    let _ = std::fs::remove_file(file_of(dir, pane));
}

/// Every record that reads, in no order.
pub fn all(dir: &Path) -> Vec<Record> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect()
}

/// The transcript of session `session_id`, if a record holds it.
pub fn transcript_of(session_id: &str) -> Option<PathBuf> {
    all(&dir())
        .into_iter()
        .find(|r| r.session_id == session_id)
        .and_then(|r| r.transcript)
}

/// Which agent runs in `pane`: the one its record names, else Claude.
pub fn kind_of(pane: &str) -> AgentKind {
    load(&dir(), pane).map_or(AgentKind::Claude, |r| r.agent)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(pane: &str, state: State) -> Record {
        Record {
            agent: AgentKind::Codex,
            session_id: "s1".into(),
            transcript: Some("/t/rollout.jsonl".into()),
            cwd: "/w".into(),
            pid: 7,
            pane: pane.into(),
            state,
        }
    }

    #[test]
    fn a_pane_has_one_record_and_the_last_save_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("aq-sessions");
        assert_eq!(all(&dir), []);
        save(&dir, &record("%1", State::New)).unwrap();
        save(&dir, &record("%1", State::Busy)).unwrap();
        save(&dir, &record("%2", State::Idle)).unwrap();
        assert_eq!(load(&dir, "%1"), Some(record("%1", State::Busy)));
        assert_eq!(all(&dir).len(), 2);
        forget(&dir, "%1");
        assert_eq!(load(&dir, "%1"), None);
        assert_eq!(all(&dir), [record("%2", State::Idle)]);
    }

    #[test]
    fn a_file_that_does_not_read_is_passed_over() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("1.json"), "not json").unwrap();
        assert_eq!(all(tmp.path()), []);
    }
}
