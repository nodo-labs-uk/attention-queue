use anyhow::{Context, Result};
use serde::Deserialize;
use std::process::Command;

use super::AgentStatus;

/// The most `claude agents --json` may take.
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeProc {
    pub pid: u32,
    pub session_id: String,
    pub status: AgentStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    pid: u32,
    session_id: String,
    #[serde(default)]
    status: String,
}

/// Parses `claude agents --json`, keeping interactive and background
/// entries. A session can move into a background process that the window
/// then shows, with the window's own `claude` no longer listed; one under
/// no tmux pane, or started by a listed session, is dropped when joined.
pub fn parse_agents_json(s: &str) -> Result<Vec<ClaudeProc>> {
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(s).context("parsing claude agents --json")?;
    let mut procs = Vec::new();
    for e in entries {
        let r = match e.get("kind").and_then(|k| k.as_str()) {
            Some("interactive") => {
                serde_json::from_value::<Raw>(e).context("parsing interactive agent entry")?
            }
            // An odd background entry is skipped, so it cannot empty the list.
            Some("background") => match serde_json::from_value::<Raw>(e) {
                Ok(r) => r,
                Err(_) => continue,
            },
            _ => continue,
        };
        procs.push(ClaudeProc {
            pid: r.pid,
            session_id: r.session_id,
            status: match r.status.as_str() {
                "busy" => AgentStatus::Busy,
                "idle" => AgentStatus::Idle,
                _ => AgentStatus::Unknown,
            },
        });
    }
    Ok(procs)
}

/// Lists the running Claude Code sessions with `claude agents --json`.
///
/// Test hook, in debug builds only: when `AQ_AGENTS_JSON` names a file,
/// that file is read instead, so the end-to-end tests can make a fake agent
/// look like Claude. A release build ignores it, so an inherited value can
/// never feed aq someone else's agent list.
pub fn list_claude_procs() -> Result<Vec<ClaudeProc>> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("AQ_AGENTS_JSON").filter(|p| !p.is_empty()) {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.to_string_lossy()))?;
        return parse_agents_json(&text);
    }
    // Without Claude Code there are none: the other agents' sessions still list.
    if !crate::config::on_path("claude") {
        return Ok(Vec::new());
    }
    let mut cmd = Command::new("claude");
    cmd.args(["agents", "--json"]);
    let (status, out, _) =
        super::run_for(cmd, "", LIST_TIMEOUT).context("running claude agents --json")?;
    anyhow::ensure!(status.success(), "claude agents --json failed");
    let mut procs = parse_agents_json(&out)?;
    let sessions =
        std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".claude/sessions"));
    for p in &mut procs {
        let record = sessions
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join(format!("{}.json", p.pid))).ok());
        if p.status == AgentStatus::Busy && record.is_some_and(|r| only_background_jobs(&r)) {
            p.status = AgentStatus::Idle;
        }
    }
    Ok(procs)
}

/// Whether Claude Code's own record of a session, `~/.claude/sessions/<pid>.json`,
/// says it is at its prompt with only background jobs running. `claude
/// agents` calls that busy, so a job that never ends, such as a command
/// waiting on a question nobody sees, would hold every message for ever.
fn only_background_jobs(record: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(record)
        .is_ok_and(|v| v.get("status").and_then(|s| s.as_str()) == Some("shell"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agents_json_keeps_interactive_and_background() {
        let s = include_str!("../../tests/fixtures/agents.json");
        let procs = parse_agents_json(s).unwrap();
        assert_eq!(procs.len(), 3);
        assert_eq!(procs[2].pid, 281000);
        assert_eq!(procs[0].pid, 279801);
        assert_eq!(procs[0].status, AgentStatus::Busy);
        assert_eq!(procs[0].session_id, "f746f93d-45a6-468c-b3f2-19373c3cf46c");
        assert_eq!(procs[1].status, AgentStatus::Idle);
    }

    #[test]
    fn odd_background_entry_does_not_empty_list() {
        let s = r#"[{"pid":9,"kind":"background"},{"pid":8,"kind":"other"},
            {"pid":1,"cwd":"/","kind":"interactive","sessionId":"x","status":"idle"}]"#;
        let procs = parse_agents_json(s).unwrap();
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].pid, 1);
    }

    #[test]
    fn a_session_with_only_background_jobs_is_at_its_prompt() {
        assert!(only_background_jobs(r#"{"pid":1,"status":"shell"}"#));
        for not in [
            r#"{"status":"busy"}"#,
            r#"{"status":"idle"}"#,
            "{}",
            "not json",
        ] {
            assert!(!only_background_jobs(not), "{not}");
        }
    }

    #[test]
    fn unknown_status_maps_to_unknown() {
        let s = r#"[{"pid":1,"cwd":"/","kind":"interactive","sessionId":"x","status":"weird"}]"#;
        assert_eq!(
            parse_agents_json(s).unwrap()[0].status,
            AgentStatus::Unknown
        );
    }
}
