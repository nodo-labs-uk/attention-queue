use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::model::{AgentKind, Checkout, Mode};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    pub modes: BTreeMap<PathBuf, Mode>,
    /// `:check`: the command each project's change must pass in peer mode
    /// before it is reviewed, run by `sh`.
    pub checks: BTreeMap<PathBuf, String>,
    /// The mode of a project with none of its own in `modes`.
    pub default_mode: Mode,
    /// The tour has been finished or skipped once, so it no longer opens
    /// by itself.
    pub tutorial_done: bool,
    /// `f` hid the file list on review and shell change cards.
    pub hide_files: bool,
    /// F3 showed the row of keys along the bottom.
    pub show_keys: bool,
    /// `r`: words a minute when reading fast.
    pub read_wpm: u32,
    /// `O`: sets of repos opened together, by name. Saved by aq when one is
    /// opened, not written by hand.
    pub workspaces: BTreeMap<String, Workspace>,
    /// The agent new sessions start and whose models write aq's summaries.
    /// Unset, it is Claude Code if installed, else Codex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentKind>,
    /// Show a desktop notification for a card that waits while you are away
    /// from aq.
    pub notifications: bool,
    /// Write `activity.jsonl` for timesheets. Off unless set by hand.
    pub activity_log: bool,
    /// How many days the activity log keeps a line.
    pub activity_log_days: u32,
    /// How `a` merges a PR once you say yes.
    pub merge_method: MergeMethod,
    /// The agent that reviews in peer mode. Unset, or of the same provider
    /// as the session, it is an installed one of another provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_reviewer: Option<AgentKind>,
    /// How many times a reviewer's comments go back to the session before
    /// what is left comes to you.
    pub peer_rounds: u32,
    /// How many texts from closed boxes `Ctrl-P` can bring back.
    pub typed_kept: u32,
    /// Replies that keys `1` to `9` send on a question card or a picked
    /// session, in that order.
    pub replies: Vec<String>,
    /// Owners (`owner`) or repos (`owner/name`) to count as the user's own
    /// for flagged actions, besides what GitHub says. Read when aq starts.
    pub inside: Vec<String>,
    /// Owners or repos never to count as the user's own, even when GitHub
    /// would.
    pub outside: Vec<String>,
}

/// How a PR is merged: `gh pr merge`'s `--rebase`, `--merge` or `--squash`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MergeMethod {
    #[default]
    Rebase,
    Merge,
    Squash,
}

impl MergeMethod {
    pub const ALL: [MergeMethod; 3] =
        [MergeMethod::Rebase, MergeMethod::Merge, MergeMethod::Squash];

    pub fn name(self) -> &'static str {
        match self {
            MergeMethod::Rebase => "rebase",
            MergeMethod::Merge => "merge",
            MergeMethod::Squash => "squash",
        }
    }
}

impl Config {
    /// The agent to start sessions with and to ask for summaries: the one
    /// set, else the first installed of Claude Code, Codex and pi, else
    /// Claude Code, so its absence is what the error names.
    pub fn agent(&self) -> AgentKind {
        // An agent that cannot be the default counts as none.
        let set = self.agent.filter(|a| a.can_be_default());
        set.unwrap_or_else(|| {
            AgentKind::ALL
                .into_iter()
                .filter(|a| a.can_be_default())
                .find(|a| on_path(a.program()))
                .unwrap_or_default()
        })
    }
}

/// Whether `program` is a file in one of `$PATH`'s folders.
pub fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// A folder and the git repos in it that open together, each a session in
/// a tmux session named after the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub root: PathBuf,
    /// Relative to `root`; `""` is `root` itself.
    pub repos: Vec<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: "tokyo-night".to_string(),
            modes: BTreeMap::new(),
            checks: BTreeMap::new(),
            default_mode: Mode::Vibe,
            tutorial_done: false,
            hide_files: false,
            show_keys: false,
            read_wpm: 350,
            workspaces: BTreeMap::new(),
            agent: None,
            notifications: true,
            activity_log: false,
            activity_log_days: 7,
            merge_method: MergeMethod::Rebase,
            peer_reviewer: None,
            peer_rounds: 2,
            typed_kept: 10,
            replies: vec![
                "Merge it.".into(),
                "Commit, push and open a PR.".into(),
                "Go ahead with your recommendations.".into(),
            ],
            inside: Vec::new(),
            outside: Vec::new(),
        }
    }
}

impl Config {
    /// A missing file gives the defaults; any other failure is an error.
    pub fn load(path: &Path) -> Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serialising config")?;
        write_atomic(path, text.as_bytes())
    }

    pub fn mode_for(&self, checkout: &Checkout) -> Mode {
        self.modes
            .get(&checkout.0)
            .copied()
            .unwrap_or(self.default_mode)
    }

    pub fn set_mode(&mut self, checkout: &Checkout, mode: Mode) {
        self.modes.insert(checkout.0.clone(), mode);
    }
}

/// Writes `bytes` to `path` through a temp file in the same directory and a
/// rename, so a crash never leaves a half-written file. Makes the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .with_context(|| format!("creating a temp file in {}", dir.display()))?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.as_file().sync_all())
        .with_context(|| format!("writing {}", tmp.path().display()))?;
    tmp.persist(path)
        .with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    pub themes_dir: PathBuf,
    pub state_dir: PathBuf,
    /// Where `E`'s quick sessions run.
    pub quick_dir: PathBuf,
    pub socket: PathBuf,
}

pub fn paths() -> Paths {
    paths_with(|k| std::env::var(k).ok())
}

/// Same as `paths`, with the environment lookup supplied by the caller.
pub fn paths_with(env: impl Fn(&str) -> Option<String>) -> Paths {
    let get = |k: &str| env(k).filter(|v| !v.is_empty());
    let home = get("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let config_dir = get("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("aq");
    let state_dir = get("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/state"))
        .join("aq");
    let quick_dir = get("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("aq/quick");
    let socket = match (get("AQ_SOCKET"), get("XDG_RUNTIME_DIR")) {
        (Some(s), _) => PathBuf::from(s),
        (None, Some(r)) => PathBuf::from(r).join("aq.sock"),
        (None, None) => fallback_socket_dir().join("aq.sock"),
    };
    Paths {
        config_file: config_dir.join("config.toml"),
        themes_dir: config_dir.join("themes"),
        state_dir,
        quick_dir,
        socket,
    }
}

/// `/tmp/aq-$UID`, used when `$XDG_RUNTIME_DIR` is not set.
pub fn fallback_socket_dir() -> PathBuf {
    PathBuf::from(format!("/tmp/aq-{}", current_uid()))
}

pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn missing_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load(&dir.path().join("nope.toml")).unwrap();
        assert_eq!(cfg.theme, "tokyo-night");
        assert_eq!(cfg.mode_for(&Checkout::new("/anything")), Mode::Vibe);
    }

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub/config.toml");
        let x = Checkout::new("/tmp/x");
        let mut cfg = Config::default();
        cfg.set_mode(&x, Mode::Step);
        cfg.workspaces.insert(
            "billing".into(),
            Workspace {
                root: "/w/billing".into(),
                repos: vec!["api".into(), "".into()],
            },
        );
        cfg.save(&file).unwrap();
        let loaded = Config::load(&file).unwrap();
        assert_eq!(loaded.mode_for(&x), Mode::Step);
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn save_replaces_the_file_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "theme = \"old\"\n").unwrap();
        Config::default().save(&file).unwrap();
        assert_eq!(Config::load(&file).unwrap(), Config::default());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["config.toml"]);
    }

    #[test]
    fn paths_follow_xdg() {
        let p = paths_with(env_of(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_STATE_HOME", "/s"),
            ("XDG_RUNTIME_DIR", "/r"),
        ]));
        assert_eq!(p.socket, PathBuf::from("/r/aq.sock"));
        assert_eq!(p.config_file, PathBuf::from("/c/aq/config.toml"));
        assert_eq!(p.themes_dir, PathBuf::from("/c/aq/themes"));
        assert_eq!(p.state_dir, PathBuf::from("/s/aq"));
    }

    #[test]
    fn paths_default_under_home() {
        let p = paths_with(env_of(&[("HOME", "/h"), ("XDG_RUNTIME_DIR", "/r")]));
        assert_eq!(p.config_file, PathBuf::from("/h/.config/aq/config.toml"));
        assert_eq!(p.state_dir, PathBuf::from("/h/.local/state/aq"));
    }

    #[test]
    fn socket_falls_back_to_tmp() {
        let p = paths_with(env_of(&[("HOME", "/h")]));
        assert!(p.socket.to_string_lossy().starts_with("/tmp/aq-"));
        assert!(p.socket.ends_with("aq.sock"));
    }

    #[test]
    fn aq_socket_overrides() {
        let p = paths_with(env_of(&[
            ("XDG_RUNTIME_DIR", "/r"),
            ("AQ_SOCKET", "/x/test.sock"),
        ]));
        assert_eq!(p.socket, PathBuf::from("/x/test.sock"));
    }
}
