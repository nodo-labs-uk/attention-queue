//! Agent updates: the version of each agent installed, the newest one
//! released, which sessions run an older program than the one installed,
//! and the command that updates each agent.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::model::{AgentId, AgentKind};

/// How long an agent's `--version` may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the registry may take to answer.
const REGISTRY_TIMEOUT: &str = "10";
/// How long an agent's updater may take.
pub const UPDATE_TIMEOUT: Duration = Duration::from_secs(300);

/// What aq knows of one agent's program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindVersion {
    pub kind: AgentKind,
    /// From `<program> --version`.
    pub installed: Option<String>,
    /// The newest release on npm, if it was asked.
    pub latest: Option<String>,
    /// When the program's file last changed: an update replaces it.
    pub changed_at: Option<SystemTime>,
}

impl KindVersion {
    /// A newer release is out than the one installed.
    pub fn outdated(&self) -> bool {
        match (&self.installed, &self.latest) {
            (Some(i), Some(l)) => newer(l, i),
            _ => false,
        }
    }
}

/// The npm package of each agent released there, to learn its newest
/// version. Antigravity is not on npm.
pub fn package(kind: AgentKind) -> Option<&'static str> {
    match kind {
        AgentKind::Claude => Some("@anthropic-ai/claude-code"),
        AgentKind::Codex => Some("@openai/codex"),
        AgentKind::Pi => Some("@earendil-works/pi-coding-agent"),
        AgentKind::Antigravity => None,
    }
}

/// The agent's own command that updates it.
pub fn update_args(kind: AgentKind) -> Option<&'static [&'static str]> {
    match kind {
        AgentKind::Claude => Some(&["update"]),
        AgentKind::Codex => Some(&["update"]),
        AgentKind::Pi => Some(&["update", "self"]),
        AgentKind::Antigravity => Some(&["update"]),
    }
}

/// The agents installed that aq can update.
pub fn installed() -> Vec<AgentKind> {
    AgentKind::ALL
        .into_iter()
        .filter(|k| update_args(*k).is_some() && crate::config::on_path(k.program()))
        .collect()
}

/// Whether version `a` is newer than `b`, compared number by number.
pub fn newer(a: &str, b: &str) -> bool {
    let nums = |v: &str| -> Vec<u64> {
        v.split(['.', '-', '+'])
            .map_while(|p| p.parse().ok())
            .collect()
    };
    nums(a) > nums(b)
}

/// The first word of `text` that reads as a version: `2.1.3 (Claude
/// Code)`, `codex-cli 0.172.0`.
pub fn version_in(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| {
            w.contains('.')
                && w.split('.')
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_string)
}

/// Seconds since a process started, from `ps`'s `etime`:
/// `[[dd-]hh:]mm:ss`.
pub fn elapsed_secs(etime: &str) -> Option<u64> {
    let (days, rest) = match etime.trim().split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, etime.trim()),
    };
    let mut secs = 0;
    for part in rest.split(':') {
        secs = secs * 60 + part.parse::<u64>().ok()?;
    }
    Some(days * 86_400 + secs)
}

/// The installed version of `kind`, from its `--version`.
fn installed_version(kind: AgentKind) -> Option<String> {
    let mut cmd = Command::new(kind.program());
    cmd.arg("--version");
    let (status, out, _) = crate::agents::run_for(cmd, "", VERSION_TIMEOUT).ok()?;
    status.success().then(|| version_in(&out)).flatten()
}

/// The newest release of `kind` on npm.
fn latest_version(kind: AgentKind) -> Option<String> {
    let url = format!("https://registry.npmjs.org/{}/latest", package(kind)?);
    let mut cmd = Command::new("curl");
    cmd.args(["-fsS", "--max-time", REGISTRY_TIMEOUT, &url]);
    let (status, out, _) = crate::agents::run_for(cmd, "", VERSION_TIMEOUT).ok()?;
    let v: serde_json::Value = serde_json::from_str(&out)
        .ok()
        .filter(|_| status.success())?;
    v["version"].as_str().map(str::to_string)
}

/// When the file `program` runs last changed. Its change time, not its
/// modification time: npm keeps the times the package was packed with.
fn changed_at(program: &str) -> Option<SystemTime> {
    use std::os::unix::fs::MetadataExt;
    let path = which(program)?.canonicalize().ok()?;
    let meta = std::fs::metadata(path).ok()?;
    let secs = u64::try_from(meta.ctime()).ok()?;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

fn which(program: &str) -> Option<std::path::PathBuf> {
    std::env::var_os("PATH")?
        .to_str()?
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|p| p.is_file())
}

/// What aq knows of each installed agent's program, the newest releases
/// too when `online`.
pub fn check(online: bool) -> Vec<KindVersion> {
    installed()
        .into_iter()
        .map(|kind| KindVersion {
            kind,
            installed: installed_version(kind),
            latest: online.then(|| latest_version(kind)).flatten(),
            changed_at: changed_at(kind.program()),
        })
        .collect()
}

/// The sessions of `agents` that started before their program last
/// changed, so they run the program as it was.
pub fn stale(agents: &[(AgentId, AgentKind)], versions: &[KindVersion]) -> Vec<AgentId> {
    if agents.is_empty() {
        return Vec::new();
    }
    let pids: Vec<String> = agents.iter().map(|(id, _)| id.pid.to_string()).collect();
    let mut cmd = Command::new("ps");
    cmd.args(["-o", "pid=,etime=", "-p", &pids.join(",")]);
    let Ok((_, out, _)) = crate::agents::run_for(cmd, "", VERSION_TIMEOUT) else {
        return Vec::new();
    };
    let now = SystemTime::now();
    let started = |pid: u32| {
        out.lines().find_map(|l| {
            let (p, etime) = l.trim().split_once(char::is_whitespace)?;
            (p.parse::<u32>().ok()? == pid)
                .then(|| elapsed_secs(etime))
                .flatten()
                .and_then(|s| now.checked_sub(Duration::from_secs(s)))
        })
    };
    agents
        .iter()
        .filter(|(id, kind)| {
            let changed = versions
                .iter()
                .find(|v| v.kind == *kind)
                .and_then(|v| v.changed_at);
            // A minute's slack: ps counts in whole seconds.
            matches!((started(id.pid), changed), (Some(s), Some(c))
                if s + Duration::from_secs(60) < c)
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Runs the updater of each of `kinds`, one after the other. Each gives
/// its error, the last line it wrote, if it failed.
pub fn run(kinds: &[AgentKind]) -> Vec<(AgentKind, Result<(), String>)> {
    kinds
        .iter()
        .filter_map(|&kind| {
            let args = update_args(kind)?;
            let mut cmd = Command::new(kind.program());
            cmd.args(args);
            let result = match crate::agents::run_for(cmd, "", UPDATE_TIMEOUT) {
                Ok((status, _, _)) if status.success() => Ok(()),
                Ok((_, out, err)) => Err(last_line(&err)
                    .or_else(|| last_line(&out))
                    .unwrap_or_else(|| "it failed".into())),
                Err(e) => Err(e.to_string()),
            };
            Some((kind, result))
        })
        .collect()
}

fn last_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(|l| {
            crate::agents::tmux::strip_controls(l)
                .chars()
                .take(120)
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared_number_by_number() {
        assert_eq!(
            version_in("2.1.351 (Claude Code)").as_deref(),
            Some("2.1.351")
        );
        assert_eq!(version_in("codex-cli 0.172.0").as_deref(), Some("0.172.0"));
        assert_eq!(version_in("pi v1.10.0\n").as_deref(), Some("1.10.0"));
        assert_eq!(version_in("no version here"), None);
        assert!(newer("2.1.352", "2.1.351"));
        assert!(newer("0.10.0", "0.9.9"));
        assert!(!newer("2.1.351", "2.1.351"));
        assert!(!newer("1.9.0", "1.10.0"));
    }

    #[test]
    fn ps_elapsed_times_are_read_in_seconds() {
        assert_eq!(elapsed_secs("05:07"), Some(307));
        assert_eq!(elapsed_secs(" 1:02:03"), Some(3723));
        assert_eq!(elapsed_secs("2-01:00:00"), Some(2 * 86_400 + 3600));
        assert_eq!(elapsed_secs("x"), None);
    }

    #[test]
    fn a_kind_is_outdated_only_when_a_newer_release_is_known() {
        let v = |installed: Option<&str>, latest: Option<&str>| KindVersion {
            kind: AgentKind::Claude,
            installed: installed.map(Into::into),
            latest: latest.map(Into::into),
            changed_at: None,
        };
        assert!(v(Some("1.0.0"), Some("1.0.1")).outdated());
        assert!(!v(Some("1.0.1"), Some("1.0.1")).outdated());
        assert!(!v(None, Some("1.0.1")).outdated());
        assert!(!v(Some("1.0.0"), None).outdated());
    }

    #[test]
    fn a_session_started_before_its_program_changed_is_stale() {
        let me = AgentId {
            pane: "%1".into(),
            pid: std::process::id(),
        };
        let version = |changed_at| KindVersion {
            kind: AgentKind::Claude,
            installed: None,
            latest: None,
            changed_at: Some(changed_at),
        };
        let agents = [(me.clone(), AgentKind::Claude)];
        let later = SystemTime::now() + Duration::from_secs(3600);
        assert_eq!(stale(&agents, &[version(later)]), [me]);
        let long_ago = SystemTime::UNIX_EPOCH;
        assert!(stale(&agents, &[version(long_ago)]).is_empty());
        assert!(stale(&agents, &[]).is_empty());
    }
}
