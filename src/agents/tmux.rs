use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use super::claude::{ClaudeProc, list_claude_procs};
use super::procs::{is_ancestor, pid_alive};
use super::registry::{self, Record, State};
use super::{Agent, AgentConn, Checkouts};
use crate::model::{AgentId, AgentKind};

pub const LIST_PANES_FORMAT: &str = "#{session_name}|#{window_index}|#{window_name}|#{@aq-group}|#{pane_id}|#{pane_pid}|#{pane_current_command}|#{pane_current_path}|#{@claude_waiting}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pane {
    pub session: String,
    pub window_index: u32,
    pub window_name: String,
    /// The window's `@aq-group` tag: the workspace aq opened it for, or empty.
    pub group: String,
    pub pane_id: String,
    pub pane_pid: u32,
    pub command: String,
    pub cwd: PathBuf,
    pub waiting: bool,
}

/// Parses `list-panes -F LIST_PANES_FORMAT` output. The first seven fields are split
/// from the left and the waiting flag from the right, so a `|` in the path survives.
/// A `|` in the session, window or group name cannot be told apart and drops the line.
pub fn parse_list_panes(s: &str) -> Vec<Pane> {
    s.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Pane> {
    let (rest, waiting) = line.rsplit_once('|')?;
    let mut it = rest.splitn(8, '|');
    let session = it.next()?;
    let window_index = it.next()?.parse().ok()?;
    let window_name = it.next()?;
    let group = it.next()?;
    let pane_id = it.next()?;
    let pane_pid = it.next()?.parse().ok()?;
    let command = it.next()?;
    let cwd = it.next()?;
    Some(Pane {
        session: session.into(),
        window_index,
        window_name: window_name.into(),
        group: group.into(),
        pane_id: pane_id.into(),
        pane_pid,
        command: command.into(),
        cwd: cwd.into(),
        waiting: waiting == "1",
    })
}

/// The most a tmux call may take.
const TMUX_TIMEOUT: Duration = Duration::from_secs(5);
/// `claude agents --json` is costly (a node process, about 150 MB), so it
/// runs again only when the panes change, or after this long.
const PROCS_EVERY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Default)]
pub struct TmuxConn {
    /// `Some(name)` adds `-L name` (private server, used by tests).
    pub socket: Option<String>,
    /// The last `claude agents --json` list and what it was taken for.
    pub procs: Arc<Mutex<Option<ProcsSeen>>>,
    pub checkouts: Arc<Mutex<Checkouts>>,
}

/// A `claude agents --json` list, the panes it was taken with and when.
#[derive(Debug, Clone)]
pub struct ProcsSeen {
    pub panes: Vec<PaneKey>,
    pub at: Instant,
    pub procs: Vec<ClaudeProc>,
}

/// What of a pane says the agents in it may have changed: its id, pid,
/// command and waiting flag (a turn ending changes `claude`'s status).
pub type PaneKey = (String, u32, String, bool);

pub fn pane_keys(panes: &[Pane]) -> Vec<PaneKey> {
    panes
        .iter()
        .map(|p| (p.pane_id.clone(), p.pane_pid, p.command.clone(), p.waiting))
        .collect()
}

/// Whether `seen` can stand for the agents in `panes` at `now`.
pub fn procs_fresh(seen: Option<&ProcsSeen>, panes: &[PaneKey], now: Instant) -> bool {
    seen.is_some_and(|s| s.panes == panes && now.saturating_duration_since(s.at) < PROCS_EVERY)
}

impl TmuxConn {
    fn cmd(&self) -> Command {
        let mut c = Command::new("tmux");
        if let Some(s) = &self.socket {
            c.args(["-L", s]);
        }
        c
    }

    fn list_panes(&self) -> Result<Vec<Pane>> {
        let mut cmd = self.cmd();
        cmd.args(["list-panes", "-a", "-F", LIST_PANES_FORMAT]);
        let (status, out, _) =
            super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux list-panes")?;
        anyhow::ensure!(status.success(), "tmux list-panes failed");
        // aq's own popups, a quick session among them, are not sessions to queue.
        Ok(parse_list_panes(&out)
            .into_iter()
            .filter(|p| !p.session.starts_with(POPUP_PREFIX))
            .collect())
    }

    /// Runs tmux with `args` and `input` on stdin, for at most `TMUX_TIMEOUT`.
    fn run(&self, args: &[&str], input: &str) -> Result<()> {
        let mut cmd = self.cmd();
        cmd.args(args);
        let (status, _, err) = super::run_for(cmd, input, TMUX_TIMEOUT)
            .with_context(|| format!("running tmux {}", args[0]))?;
        anyhow::ensure!(status.success(), "tmux {} failed: {}", args[0], err.trim());
        Ok(())
    }

    /// `pane`'s screen with its colours, on this connection's server.
    fn capture_styled(&self, pane: &str) -> Result<String> {
        let mut cmd = self.cmd();
        cmd.args(["capture-pane", "-p", "-e", "-t", pane]);
        let (status, out, err) =
            super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux capture-pane")?;
        anyhow::ensure!(status.success(), "{}", err.trim());
        Ok(out)
    }

    /// The claude processes, from the last list while the panes look the same.
    fn procs(&self, panes: &[Pane]) -> Result<Vec<ClaudeProc>> {
        let keys = pane_keys(panes);
        let mut seen = self.procs.lock().unwrap_or_else(|e| e.into_inner());
        if procs_fresh(seen.as_ref(), &keys, Instant::now())
            && let Some(s) = seen.as_ref()
        {
            return Ok(s.procs.clone());
        }
        let procs = list_claude_procs()?;
        *seen = Some(ProcsSeen {
            panes: keys,
            at: Instant::now(),
            procs: procs.clone(),
        });
        Ok(procs)
    }
}

/// Joins each claude process to the pane whose `pane_pid` is itself or an
/// ancestor of it. A claude started under another (by a hook or a tool,
/// as `claude -p`) is part of that session, not a session of its own.
fn join(
    panes: &[Pane],
    procs: &[ClaudeProc],
    is_ancestor: impl Fn(u32, u32) -> bool,
) -> Vec<Agent> {
    let mut agents = Vec::new();
    for p in procs {
        if procs.iter().any(|q| is_ancestor(q.pid, p.pid)) {
            continue;
        }
        let Some(pane) = panes
            .iter()
            .find(|pane| pane.pane_pid == p.pid || is_ancestor(pane.pane_pid, p.pid))
        else {
            continue;
        };
        agents.push(Agent {
            id: AgentId {
                pane: pane.pane_id.clone(),
                pid: p.pid,
            },
            kind: AgentKind::Claude,
            session: pane.session.clone(),
            group: pane.group.clone(),
            window_index: pane.window_index,
            window_name: pane.window_name.clone(),
            cwd: pane.cwd.clone(),
            checkout: None,
            session_id: p.session_id.clone(),
            status: p.status,
            waiting: pane.waiting,
            input: super::InputBox::Unseen,
            permission_mode: None,
            suggestion: None,
            last_prompt: None,
            menu: None,
            login: None,
        });
    }
    agents
}

/// Panes running an agent that no listed session is in, each with the
/// agent `runs` finds in it.
fn unlisted<'a>(
    panes: &'a [Pane],
    agents: &[Agent],
    runs: impl Fn(&Pane) -> Option<AgentKind>,
) -> Vec<(&'a Pane, AgentKind)> {
    panes
        .iter()
        .filter(|p| !agents.iter().any(|a| a.id.pane == p.pane_id))
        .filter_map(|p| Some((p, runs(p)?)))
        .collect()
}

/// The agent started in `pane`, from the command tmux names or, for Codex,
/// which npm starts through node, from the pane's command line.
fn agent_in(pane: &Pane) -> Option<AgentKind> {
    let started_as = |program: &str| {
        super::procs::args_of(pane.pane_pid)
            .iter()
            .any(|arg| Path::new(arg).file_name() == Some(program.as_ref()))
    };
    match pane.command.as_str() {
        "claude" => Some(AgentKind::Claude),
        "codex" => Some(AgentKind::Codex),
        "agy" => Some(AgentKind::Antigravity),
        "node" if started_as("codex") => Some(AgentKind::Codex),
        _ => None,
    }
}

/// The sessions other agents' hooks have recorded, each in the pane it
/// named while its process still runs there. A record whose process is gone
/// is forgotten; one for a pane not listed here (another tmux server's) is
/// left alone.
fn recorded(
    panes: &[Pane],
    records: Vec<Record>,
    alive: impl Fn(u32) -> bool,
    is_ancestor: impl Fn(u32, u32) -> bool,
    mut forget: impl FnMut(&str),
) -> Vec<Agent> {
    let mut agents = Vec::new();
    for r in records {
        if !alive(r.pid) {
            forget(&r.pane);
            continue;
        }
        let Some(pane) = panes.iter().find(|p| {
            p.pane_id == r.pane && (p.pane_pid == r.pid || is_ancestor(p.pane_pid, r.pid))
        }) else {
            continue;
        };
        let mut agent = asking_agent(pane, None);
        agent.id.pid = r.pid;
        agent.kind = r.agent;
        agent.session_id = r.session_id;
        agent.status = match r.state {
            State::Busy => super::AgentStatus::Busy,
            State::New | State::Idle => super::AgentStatus::Idle,
        };
        agent.waiting = r.state == State::Idle;
        agents.push(agent);
    }
    agents
}

/// A session Claude Code does not list yet, showing `menu` in `pane`.
fn asking_agent(pane: &Pane, menu: Option<super::ScreenMenu>) -> Agent {
    Agent {
        id: AgentId {
            pane: pane.pane_id.clone(),
            pid: pane.pane_pid,
        },
        kind: AgentKind::Claude,
        session: pane.session.clone(),
        group: pane.group.clone(),
        window_index: pane.window_index,
        window_name: pane.window_name.clone(),
        cwd: pane.cwd.clone(),
        checkout: None,
        session_id: String::new(),
        status: super::AgentStatus::Unknown,
        waiting: false,
        input: super::InputBox::Unseen,
        permission_mode: None,
        suggestion: None,
        last_prompt: None,
        menu,
        login: None,
    }
}

/// How often, and (times `SENT_CHECKS`) how long, the input box is read
/// after a send.
const SENT_POLL: Duration = Duration::from_millis(250);
const SENT_CHECKS: u32 = 6;

/// Whether the input box on `screen` holds `sent`: as typed, or as the
/// placeholder Claude Code shows for a long paste.
fn holds(kind: AgentKind, screen: &str, sent: &str) -> bool {
    let squash = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    match super::read_input_box_of(kind, screen) {
        super::InputBox::Holding(t) => {
            let (t, sent) = (squash(&t), squash(sent));
            t.starts_with("[Pasted text")
                || t.starts_with("[Pasted Content")
                || (!t.is_empty() && sent.starts_with(&t))
                || t.starts_with(&sent)
        }
        _ => false,
    }
}

/// After a message was pasted and Enter pressed: if it still sits in the
/// input box, Enter did not take (it can arrive while Claude Code is
/// starting a turn of its own), so Enter is pressed once more. A message
/// still there after that is an error, so you hear of it.
fn confirm_sent(
    kind: AgentKind,
    read: impl Fn() -> Result<String>,
    enter: impl Fn() -> Result<()>,
    sent: &str,
    poll: Duration,
) -> Result<()> {
    let still_there = || -> Result<bool> {
        for _ in 0..SENT_CHECKS {
            std::thread::sleep(poll);
            if !holds(kind, &read()?, sent) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    if !still_there()? {
        return Ok(());
    }
    enter()?;
    anyhow::ensure!(
        !still_there()?,
        "the message is still in its input box: press Enter in its window"
    );
    Ok(())
}

/// `text` without control characters other than newline and tab, C1 controls
/// (U+0080 to U+009F) included. Text pasted into a pane may come from diffs;
/// an escape sequence such as `ESC [201~` (end of bracketed paste) would
/// otherwise be read by the terminal as keystrokes.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

impl AgentConn for TmuxConn {
    fn list(&self) -> Result<Vec<Agent>> {
        let panes = self.list_panes()?;
        let procs = self.procs(&panes)?;
        let mut agents = join(&panes, &procs, is_ancestor);
        let server: Vec<&str> = self
            .socket
            .as_deref()
            .map(|s| vec!["-L", s])
            .unwrap_or_default();
        // The other agents' sessions, as their hooks recorded them.
        let dir = registry::dir();
        let others = recorded(
            &panes,
            registry::all(&dir),
            pid_alive,
            is_ancestor,
            |pane| registry::forget(&dir, pane),
        );
        for other in others {
            if !agents.iter().any(|a| a.id.pane == other.id.pane) {
                agents.push(other);
            }
        }
        // Claude Code lists a session only once its folder is trusted, and
        // Codex's hooks first run with its first prompt, so a session that
        // asks something before that is found from its pane, and listed
        // while it asks.
        for (pane, kind) in unlisted(&panes, &agents, agent_in) {
            let Ok(screen) = capture_pane(&pane.pane_id, &server) else {
                continue;
            };
            let menu = super::read_menu_of(kind, &screen);
            // A new Codex session at its prompt is listed too, so its
            // first message can come from aq.
            let at_prompt = kind.listed_from_screen()
                && super::read_input_box_of(kind, &screen) != super::InputBox::Unseen;
            // Logged out, an agent asks for that before any hook runs.
            let logged_out = crate::login::read_login(kind, &screen).is_some();
            if menu.is_some() || at_prompt || logged_out {
                let mut found = asking_agent(pane, menu);
                found.kind = kind;
                if at_prompt {
                    found.status = super::AgentStatus::Idle;
                }
                agents.push(found);
            }
        }
        {
            let mut checkouts = self.checkouts.lock().unwrap_or_else(|e| e.into_inner());
            for a in &mut agents {
                a.checkout = checkouts.of(&a.cwd);
            }
        }
        // Every session's screen, read once with its colours: its footer
        // gives the permission mode on its tab. Only an agent at its prompt
        // can take a message, so only then is its input box read: one whose
        // turn ended, or an idle one, which is how a session that has not
        // had a turn yet shows.
        for a in &mut agents {
            let Ok(styled) = self.capture_styled(&a.id.pane) else {
                continue;
            };
            let screen = super::plain_screen(&styled);
            a.menu = super::read_menu_of(a.kind, &screen);
            a.login = crate::login::read_login(a.kind, &screen);
            if a.kind.has_claude_code_ui() {
                a.permission_mode = permission_mode_on(&screen);
            }
            if a.waiting || a.status == super::AgentStatus::Idle {
                a.input = super::read_input_box_of(a.kind, &styled);
                if a.kind.has_claude_code_ui() {
                    a.suggestion = super::read_suggestion(&styled);
                }
            }
        }
        for a in &mut agents {
            a.last_prompt = crate::transcript::last_prompt_at(&a.session_id);
        }
        Ok(agents)
    }

    fn send_text(&self, agent: &AgentId, text: &str) -> Result<()> {
        let pane = agent.pane.as_str();
        let text = strip_controls(text);
        self.run(&["load-buffer", "-b", "aq", "-"], &text)?;
        self.run(&["paste-buffer", "-p", "-d", "-b", "aq", "-t", pane], "")?;
        self.run(&["send-keys", "-t", pane, "Enter"], "")?;
        confirm_sent(
            registry::kind_of(pane),
            || self.capture_styled(pane),
            || self.run(&["send-keys", "-t", pane, "Enter"], ""),
            &text,
            SENT_POLL,
        )
    }

    fn is_alive(&self, agent: &AgentId) -> bool {
        pid_alive(agent.pid)
            && self
                .list_panes()
                .is_ok_and(|ps| ps.iter().any(|p| p.pane_id == agent.pane))
    }
}

/// The tmux option aq sets while it runs, so the status line can stop
/// marking waiting windows that aq already lists.
pub const OPEN_FLAG: &str = "@aq_open";

/// Sets or clears `OPEN_FLAG` on the default tmux server, and hides tmux's
/// status line while aq's window is the one showing. Without a server
/// there is nothing to mark, so failures are ignored.
pub fn mark_open(open: bool) {
    let mut cmd = Command::new("tmux");
    if open {
        cmd.args(["set-option", "-g", OPEN_FLAG, "1"]);
    } else {
        cmd.args(["set-option", "-gu", OPEN_FLAG]);
    }
    let _ = super::run_for(cmd, "", TMUX_TIMEOUT);
    if let Ok(pane) = std::env::var("TMUX_PANE") {
        hide_status_line(&pane, open);
    }
}

/// The slot in the `session-window-changed` hook array that aq uses, out of
/// the way of hooks you set yourself.
const STATUS_HOOK: &str = "session-window-changed[4171]";

/// While `open`, aq's own session hides its status line whenever aq's
/// window (the one holding `pane`) is the current one, and shows it for
/// every other window: aq lists the sessions itself. When aq closes, the
/// hook goes and the session's status line follows the global setting again.
fn hide_status_line(pane: &str, open: bool) {
    let run = |args: &[&str]| {
        let mut cmd = Command::new("tmux");
        cmd.args(args);
        let _ = super::run_for(cmd, "", TMUX_TIMEOUT);
    };
    let Some(ids) = display(pane, "#{session_id} #{window_id}") else {
        return;
    };
    let Some((session, window)) = ids.split_once(' ') else {
        return;
    };
    if !open {
        run(&["set-hook", "-u", "-t", session, STATUS_HOOK]);
        run(&["set-option", "-u", "-t", session, "status"]);
        return;
    }
    // The flag test makes the hook do nothing once aq has closed, even if
    // it closed before it could remove the hook.
    let toggle = format!(
        "if-shell -F '#{{&&:#{{==:#{{window_id}},{window}}},#{{{OPEN_FLAG}}}}}' 'set-option status off' 'set-option -u status'"
    );
    run(&["set-hook", "-t", session, STATUS_HOOK, &toggle]);
    // Now as well: aq usually starts in the window that is showing.
    run(&[
        "if-shell",
        "-t",
        session,
        "-F",
        &format!("#{{==:#{{window_id}},{window}}}"),
        &format!("set-option -t {session} status off"),
    ]);
}

/// `format` expanded for `target`, or `None` if tmux cannot.
fn display(target: &str, format: &str) -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["display-message", "-p", "-t", target, format]);
    let (status, out, _) = super::run_for(cmd, "", TMUX_TIMEOUT).ok()?;
    status.success().then(|| out.trim().to_string())
}

/// Closes `pane`, ending what runs in it. `server` as for `capture_pane`.
pub fn kill_pane(pane: &str, server: &[&str]) -> Result<()> {
    let mut cmd = Command::new("tmux");
    cmd.args(server).args(["kill-pane", "-t", pane]);
    let (status, _, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux kill-pane")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// The tmux session that holds the `!` shell of the project in `dir`.
fn shell_session(dir: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    dir.hash(&mut hasher);
    format!("{POPUP_PREFIX}shell-{:016x}", hasher.finish())
}

/// `typed` on one line if it is one command: a line ending in `\` is
/// joined to the next. `None` for several lines, which typed as keys
/// would run all but the last.
fn one_line(typed: &str) -> Option<String> {
    let joined = typed.replace("\\\n", "");
    (!joined.contains('\n')).then_some(joined)
}

/// The project's shell in `dir`, in a popup over aq's own pane; returns
/// when the popup closes. The shell is one per project and outlives the
/// popup: Ctrl-Q hides it, and it ends when you leave it. So what runs in
/// it keeps running, and `sudo` asks for a password only as often as it
/// does in any one terminal. `typed` is copied (to the tmux buffer, and so
/// the clipboard) and typed in at the prompt, not run: by a new zsh from
/// the startup files in `zsh_dir`, and else as keys, if it is one line and
/// the shell is at its prompt.
pub fn popup_shell(
    dir: &Path,
    title: &str,
    typed: Option<&str>,
    zsh_dir: &Path,
    look: &PopupLook,
) -> Result<()> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
    let view = shell_session(dir);
    let pane = format!("={view}:");
    let running = tmux_ok(&["has-session", "-t", &format!("={view}")]).is_ok();
    let mut title = title.to_string();
    let mut command = None;
    let mut typed_in = false;
    if let Some(typed) = typed {
        let _ = Command::new("tmux")
            .args(["set-buffer", "-w", "--", typed])
            .output();
        if !running && shell.ends_with("/zsh") && write_zsh_files(zsh_dir, typed).is_ok() {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
            let real = std::env::var("ZDOTDIR").unwrap_or(home);
            command = Some(format!(
                "env ZDOTDIR={} AQ_ZDOTDIR={} {}",
                shell_quote(&zsh_dir.to_string_lossy()),
                shell_quote(&real),
                shell_quote(&shell)
            ));
            typed_in = true;
        }
    }
    if !running {
        new_view(&view, dir, command.as_deref(), look)?;
    }
    // A shell at its prompt runs itself; anything else would read the keys.
    let at_prompt = || {
        let name = shell.rsplit('/').next().unwrap_or(&shell);
        !running || display(&pane, "#{pane_current_command}").as_deref() == Some(name)
    };
    if let Some(line) = typed.filter(|_| !typed_in).and_then(one_line)
        && at_prompt()
    {
        typed_in = tmux_ok(&["send-keys", "-t", &pane, "-l", "--", &line]).is_ok();
    }
    if typed.is_some() {
        title.push_str(if typed_in {
            "· Claude's last command is typed in, Enter runs it "
        } else {
            "· Claude's last command is copied "
        });
    }
    show_session(&view, &title, look)
}

/// `path` (under `dir`) opened at `line` in $VISUAL or $EDITOR, else vi,
/// in a popup over aq that closes with the editor.
pub fn popup_editor(dir: &Path, path: &Path, line: u32, look: &PopupLook) -> Result<()> {
    let editor = ["VISUAL", "EDITOR"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|e| !e.trim().is_empty())
        .unwrap_or_else(|| "vi".into());
    let shown = path.display().to_string();
    // The editor setting may carry its own flags ("code --wait"), so it is
    // left for the shell to split; the path is quoted. A relative path
    // starts with ./ so a file named "+:!cmd" or "-c ..." is never read as
    // an option or an editor command.
    let arg = if path.is_absolute() {
        shown.clone()
    } else {
        format!("./{shown}")
    };
    let command = format!("{editor} +{line} {}", shell_quote(&arg));
    let title = format!(" {} ", crate::visible::visible_code(&shown));
    popup(dir, &title, Some(&command), look)
}

/// The key table the sessions shown in aq's popups use: Ctrl-Q in it closes
/// the popup, and every other key goes to the program as usual.
const POPUP_KEYS: &str = "aq-popup";

/// Runs a tmux command on aq's server.
fn tmux_ok(args: &[&str]) -> Result<()> {
    let mut cmd = Command::new("tmux");
    cmd.args(args);
    let (status, _, err) = super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// The mouse bindings of tmux's root table, from `list-keys -T root`, bound
/// in aq's popup table instead.
fn mouse_keys(root: &str) -> String {
    root.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("bind-key -T root ")?;
            let key = rest.split_whitespace().next()?;
            ["Mouse", "Wheel", "Click"]
                .iter()
                .any(|m| key.contains(m))
                .then(|| format!("bind-key -T {POPUP_KEYS} {rest}\n"))
        })
        .collect()
}

/// tmux session `view` in a popup over aq, through a tmux client of its
/// own, so Ctrl-Q can close it whatever runs inside. Returns when the
/// popup closes: on Ctrl-Q, or when the session ends.
fn show_session(view: &str, title: &str, look: &PopupLook) -> Result<()> {
    tmux_ok(&["set-option", "-t", view, "status", "off"])?;
    tmux_ok(&["set-option", "-t", view, "key-table", POPUP_KEYS])?;
    tmux_ok(&["bind-key", "-T", POPUP_KEYS, "C-q", "detach-client"])?;
    // tmux looks mouse events up in the session's key table too, and does
    // not fall back to root, so without these a drag never selects text.
    let mut list = Command::new("tmux");
    list.args(["list-keys", "-T", "root"]);
    let (_, root, _) = super::run_for(list, "", TMUX_TIMEOUT).context("running tmux")?;
    let mut source = Command::new("tmux");
    source.args(["source-file", "-"]);
    let (status, _, err) =
        super::run_for(source, &mouse_keys(&root), TMUX_TIMEOUT).context("running tmux")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    let socket = std::env::var("TMUX").unwrap_or_default();
    let socket = socket.split(',').next().unwrap_or_default();
    anyhow::ensure!(!socket.is_empty(), "aq is not running inside tmux");
    let attach = format!(
        "TMUX= tmux -S {} attach -t {}",
        shell_quote(socket),
        shell_quote(&format!("={view}"))
    );
    let mut cmd = Command::new("tmux");
    cmd.args(["display-popup", "-E", "-T", &look.title(title)])
        .args(look.args(aq_origin()));
    if let Ok(pane) = std::env::var("TMUX_PANE") {
        cmd.args(["-t", &pane]);
    }
    cmd.arg(format_literal(&attach));
    let client = std::env::var("TMUX_PANE")
        .ok()
        .and_then(|pane| display(&pane, "#{client_name}"));
    let open = std::sync::atomic::AtomicBool::new(true);
    let out = std::thread::scope(|s| {
        if let Some(client) = &client {
            s.spawn(|| forward_copies(&open, client, &[]));
        }
        let out = cmd.output();
        open.store(false, std::sync::atomic::Ordering::Relaxed);
        out
    })
    .context("running tmux display-popup")?;
    anyhow::ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

/// While `open`, sends each copy made in a popup on to the clipboard of
/// `client`, aq's own. A copy inside a popup reaches only the popup's
/// tmux client, whose terminal is the popup and has no clipboard, so
/// without this nothing selected in the shell could be pasted elsewhere.
/// `server` as for `capture_pane`.
fn forward_copies(open: &std::sync::atomic::AtomicBool, client: &str, server: &[&str]) {
    let mut last = newest_buffer(server);
    while open.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        let now = newest_buffer(server);
        if now != last
            && let Some(name) = &now
        {
            let _ = forward_buffer(name, client, server);
        }
        last = now;
    }
}

/// The name of tmux's newest paste buffer: tmux lists the newest first.
fn newest_buffer(server: &[&str]) -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(server)
        .args(["list-buffers", "-F", "#{buffer_name}"]);
    let (status, out, _) = super::run_for(cmd, "", TMUX_TIMEOUT).ok()?;
    status
        .success()
        .then(|| out.lines().next().map(str::to_string))
        .flatten()
}

/// Sends buffer `name` to the clipboard of `client`, keeping its name, so
/// it does not count as a new copy.
fn forward_buffer(name: &str, client: &str, server: &[&str]) -> Result<()> {
    let mut show = Command::new("tmux");
    show.args(server).args(["show-buffer", "-b", name]);
    let (status, text, err) = super::run_for(show, "", TMUX_TIMEOUT)?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    let mut load = Command::new("tmux");
    load.args(server)
        .args(["load-buffer", "-w", "-b", name, "-t", client, "-"]);
    let (status, _, err) = super::run_for(load, &text, TMUX_TIMEOUT)?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// A session's own window in a popup over aq, in the same window as W's, with
/// `command` (`/mcp`) and a space typed in its box if `type_it`
/// and the box is empty. The popup attaches to a session of its
/// own, grouped with the agent's, so the agent's tmux session stays on the
/// window it shows. Ctrl-Q closes the popup and that session goes.
pub fn popup_session(
    session: &str,
    window: u32,
    pane: &str,
    title: &str,
    command: &str,
    type_it: bool,
    look: &PopupLook,
) -> Result<()> {
    let tmux = tmux_ok;
    let view = format!("aq-slash-{}", std::process::id());
    let exact = format!("={view}");
    let _ = tmux(&["kill-session", "-t", &exact]);
    tmux(&[
        "new-session",
        "-d",
        "-s",
        &view,
        "-t",
        &format!("={session}"),
    ])?;
    // tmux sizes a window to the client that used it last, so the session
    // draws to fit the popup while it shows. Its own size comes back after.
    let size = display(pane, "#{window_width} #{window_height}");
    let fixed = Command::new("tmux")
        .args(["show-options", "-wqv", "-t", pane, "window-size"])
        .output()
        .is_ok_and(|o| !o.stdout.trim_ascii().is_empty());
    let shown = (|| {
        tmux(&["select-window", "-t", &format!("{view}:{window}")])?;
        // aq reads a working session's box only now, so it is read here.
        let empty =
            capture_styled(pane).is_ok_and(|s| super::read_input_box(&s) == super::InputBox::Empty);
        if type_it && empty {
            paste(pane, &format!("{command} "))?;
        }
        show_session(&view, title, look)
    })();
    let _ = tmux(&["kill-session", "-t", &exact]);
    if let Some((w, h)) = size.as_deref().and_then(|s| s.split_once(' ')) {
        let _ = tmux(&["resize-window", "-t", pane, "-x", w, "-y", h]);
        // resize-window fixes the size; let it follow its clients again.
        if !fixed {
            let _ = tmux(&["set-option", "-wu", "-t", pane, "window-size"]);
        }
    }
    // The popup showed the session's own pane, so the command ran in the
    // session. Its panel takes the place of the input box until closed, so
    // it is closed here, one Esc per level of /mcp's menus; a command aq
    // typed and nobody used is taken out again.
    for _ in 0..4 {
        match capture_pane(pane, &[]).map(|s| slash_left(&s, command)) {
            Ok(SlashLeft::Panel) => {
                let _ = press(pane, "Escape", &[]);
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            Ok(SlashLeft::Typed) => {
                clear_box(pane);
                break;
            }
            _ => break,
        }
    }
    shown
}

/// How long a `/btw` answer may take.
const BTW_TIMEOUT: Duration = Duration::from_secs(180);

/// Asks `question` with Claude Code's own `/btw` in `pane` and returns the
/// answer. The question is pasted into the session's box, which must be
/// empty, and sent only once the box holds it. Once answered, the panel's
/// `c` copies the whole answer into a tmux buffer, which is read and
/// deleted, and Esc closes the panel.
pub fn ask_btw(pane: &str, question: &str) -> Result<String> {
    anyhow::ensure!(
        super::read_input_box(&capture_styled(pane)?) == super::InputBox::Empty,
        "its box is not empty, or not on screen"
    );
    let typed = format!("/btw {}", question.replace(['\n', '\r'], " ").trim());
    let typed = strip_controls(&typed);
    paste(pane, &typed)?;
    let holds_it = || capture_pane(pane, &[]).is_ok_and(|s| box_holds(&s, &typed));
    // Enter on anything else would send it to the session as a message.
    if !(0..10).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        holds_it()
    }) {
        clear_box(pane);
        anyhow::bail!("its box did not take the question as typed; a shorter one may work");
    }
    tmux_ok(&["send-keys", "-t", pane, "Enter"])?;
    let start = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let screen = capture_pane(pane, &[])?;
        match btw_panel(&screen) {
            BtwPanel::Answered => break,
            BtwPanel::Answering => {}
            BtwPanel::Closed if start.elapsed() > Duration::from_secs(5) => {
                // The question may still be in the box, unsent: take it out.
                if holds_it() {
                    clear_box(pane);
                }
                anyhow::bail!("the /btw panel did not open, or closed before it answered")
            }
            BtwPanel::Closed => {}
        }
        if start.elapsed() > BTW_TIMEOUT {
            close_btw(pane);
            anyhow::bail!("no answer after {} s", BTW_TIMEOUT.as_secs());
        }
    }
    let before = buffer_names();
    press(pane, "c", &[])?;
    let copied = (0..20).find_map(|_| {
        std::thread::sleep(Duration::from_millis(100));
        buffer_names().into_iter().find(|b| !before.contains(b))
    });
    let answer = copied
        .context("the /btw panel did not copy its answer")
        .and_then(|name| show_buffer(&name).context("reading the copied answer"));
    close_btw(pane);
    // Claude Code can copy it twice; every new buffer holding it goes.
    if let Ok(text) = &answer {
        for name in buffer_names().into_iter().filter(|b| !before.contains(b)) {
            if show_buffer(&name).as_ref() == Some(text) {
                let _ = tmux_ok(&["delete-buffer", "-b", &name]);
            }
        }
    }
    answer
}

/// Pastes `text` into `pane`. Typed as keys it would run as vim commands
/// when Claude Code's box is in NORMAL mode; a paste goes in as text.
fn paste(pane: &str, text: &str) -> Result<()> {
    let mut load = Command::new("tmux");
    load.args(["load-buffer", "-b", "aq-slash", "-"]);
    let (status, _, err) = super::run_for(load, text, TMUX_TIMEOUT)?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    tmux_ok(&["paste-buffer", "-p", "-d", "-b", "aq-slash", "-t", pane])
}

/// Whether the input box on the plain `screen` holds `text` and nothing
/// else, however the box wraps it. Not a styled one: Claude Code colours a
/// command it knows, and coloured text is not read as typed.
fn box_holds(screen: &str, text: &str) -> bool {
    let squeezed = |s: &str| s.split_whitespace().collect::<String>();
    matches!(super::read_input_box(screen), super::InputBox::Holding(held)
        if squeezed(&held) == squeezed(text))
}

/// Takes out what aq put in the empty box of `pane`. Ctrl-U clears a line
/// at a time, in either vim mode, until it changes nothing.
fn clear_box(pane: &str) {
    let held = || {
        capture_pane(pane, &[])
            .map(|s| super::read_input_box(&s))
            .ok()
    };
    let mut before = held();
    for _ in 0..20 {
        let _ = press(pane, "C-u", &[]);
        std::thread::sleep(Duration::from_millis(100));
        let now = held();
        if now == before || now == Some(super::InputBox::Empty) {
            return;
        }
        before = now;
    }
}

/// The text of tmux paste buffer `name`.
fn show_buffer(name: &str) -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["show-buffer", "-b", name]);
    match super::run_for(cmd, "", TMUX_TIMEOUT) {
        Ok((status, out, _)) if status.success() => Some(out),
        _ => None,
    }
}

/// The names of tmux's paste buffers.
fn buffer_names() -> Vec<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["list-buffers", "-F", "#{buffer_name}"]);
    super::run_for(cmd, "", TMUX_TIMEOUT)
        .map(|(_, out, _)| out.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Closes the `/btw` panel in `pane` if it is open. Escape is pressed once
/// only: a second one would reach the session and stop its turn.
fn close_btw(pane: &str) {
    let open = |pane: &str| {
        capture_pane(pane, &[]).is_ok_and(|s| slash_left(&s, "/btw") == SlashLeft::Panel)
    };
    if !open(pane) {
        return;
    }
    let _ = press(pane, "Escape", &[]);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(100));
        if !open(pane) {
            return;
        }
    }
}

/// `pane`'s screen with its colours, on aq's server.
pub fn capture_styled(pane: &str) -> Result<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["capture-pane", "-p", "-e", "-t", pane]);
    let (status, out, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux capture-pane")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(out)
}

/// How far a `/btw` panel on a screen has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BtwPanel {
    Closed,
    Answering,
    /// Done: its footer offers `c to copy`.
    Answered,
}

/// The last two rows with text, as one line: the `/btw` panel's footer
/// wraps onto a second row on a narrow screen, as while the session works.
/// In lower case: Claude Code writes `Esc` or `esc`, depending on its version.
fn btw_footer(screen: &str) -> String {
    let mut rows: Vec<&str> = screen
        .lines()
        .rev()
        .filter(|r| !r.trim().is_empty())
        .take(2)
        .map(str::trim)
        .collect();
    rows.reverse();
    rows.join(" ").to_lowercase()
}

fn btw_panel(screen: &str) -> BtwPanel {
    if slash_left(screen, "/btw") != SlashLeft::Panel {
        return BtwPanel::Closed;
    }
    if btw_footer(screen).contains("c to copy") {
        BtwPanel::Answered
    } else {
        BtwPanel::Answering
    }
}

/// Where a popup goes over aq's pane, and its colours: those of aq's own
/// tall windows, so every window over aq looks the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopupLook {
    /// Column and row in aq's pane, width and height, border included.
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    /// `#rrggbb`, or tmux's `default`. The border and the title share a
    /// colour; `key` and `dim` colour the close hint.
    pub border: String,
    pub bg: String,
    pub fg: String,
    pub key: String,
    pub dim: String,
}

impl PopupLook {
    /// The popup's title as aq's own windows draw theirs: `title` at the
    /// left in bold, `Ctrl-Q close` at the right. `title` is shown as
    /// written, never run as a tmux format.
    fn title(&self, title: &str) -> String {
        let (key, what) = crate::ui::window::CLOSE;
        format!(
            "#[fg={},bold] {} #[default]#[align=right]#[fg={},bold] {key}#[default]#[fg={}] {what} ",
            self.border,
            format_literal(title.trim()),
            self.key,
            self.dim,
        )
    }

    /// `display-popup` flags for this look, over aq's pane whose top-left
    /// corner is at `origin` on the screen. tmux takes `-y` as the row
    /// below the popup.
    fn args(&self, origin: (u16, u16)) -> Vec<String> {
        let (left, top) = origin;
        vec![
            "-b".into(),
            "rounded".into(),
            "-S".into(),
            format!("fg={},bg={}", self.border, self.bg),
            "-s".into(),
            format!("bg={},fg={}", self.bg, self.fg),
            "-x".into(),
            (left + self.x).to_string(),
            "-y".into(),
            (top + self.y + self.height).to_string(),
            "-w".into(),
            self.width.to_string(),
            "-h".into(),
            self.height.to_string(),
        ]
    }
}

/// Where aq's own pane starts on the screen.
fn aq_origin() -> (u16, u16) {
    std::env::var("TMUX_PANE")
        .ok()
        .and_then(|p| display(&p, "#{pane_left} #{pane_top}"))
        .and_then(|s| {
            let (x, y) = s.split_once(' ')?;
            Some((x.parse().ok()?, y.parse().ok()?))
        })
        .unwrap_or((0, 0))
}

/// What a `/btw` or `/mcp` popup left in its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SlashLeft {
    /// Claude Code's /btw panel or one of /mcp's menus, still open.
    Panel,
    /// The command aq typed, still alone in the input box.
    Typed,
    Nothing,
}

fn slash_left(screen: &str, command: &str) -> SlashLeft {
    let rows: Vec<&str> = screen.lines().collect();
    if let Some(p) = super::input_row(&rows) {
        let typed = rows[p].trim_start_matches('❯').replace('\u{a0}', " ");
        let typed = typed.trim();
        // Claude Code greys in what the command takes, as `[question]`.
        let alone = typed == command
            || typed
                .strip_prefix(command)
                .is_some_and(|rest| rest.trim_start().starts_with('['));
        return if alone {
            SlashLeft::Typed
        } else {
            SlashLeft::Nothing
        };
    }
    let footer = rows.iter().rev().find(|r| !r.trim().is_empty());
    let open = match command {
        "/btw" => {
            rows.iter().any(|r| r.trim_start().starts_with("/btw "))
                && btw_footer(screen).contains("esc to close")
        }
        "/mcp" => {
            rows.iter()
                .any(|r| matches!(r.trim(), "MCP servers" | "MCP server"))
                && footer.is_some_and(|f| f.to_lowercase().contains("esc to"))
        }
        _ => false,
    };
    if open {
        SlashLeft::Panel
    } else {
        SlashLeft::Nothing
    }
}

/// How the tmux sessions behind aq's popups are named. Their panes are left
/// out of the session list, so a quick session makes no tab or cards.
const POPUP_PREFIX: &str = "aq-popup-";

/// `E`: a new Claude session in a popup over aq, in `dir`, made for it.
/// One folder for every quick session, so Claude asks to trust it only the
/// first time. aq's hooks are off in it, so its prompts show in the popup.
/// When the popup closes, the folder goes if it is empty; if the session
/// left files, they stay and the note returned says where.
pub fn popup_quick(agent: AgentKind, dir: &Path, look: &PopupLook) -> Result<Option<String>> {
    std::fs::create_dir_all(dir)?;
    // A socket that is not there: aq's hooks let the agent go on as without aq.
    let command = format!("AQ_SOCKET=/nonexistent/aq.sock {}", agent.program());
    let shown = popup(dir, "Quick session", Some(&command), look);
    let empty = std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none());
    if empty {
        let _ = std::fs::remove_dir(dir);
    }
    shown?;
    Ok((!empty).then(|| format!("The quick session left files in {}", dir.display())))
}

/// A tmux popup over aq in `dir`, running `command` or else the shell. The
/// command runs in a tmux session of its own, so Ctrl-Q closes the popup
/// as it does `b`'s; the session and what runs in it go with the popup.
fn popup(dir: &Path, title: &str, command: Option<&str>, look: &PopupLook) -> Result<()> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let view = format!("{POPUP_PREFIX}{}-{n}", std::process::id());
    new_view(&view, dir, command, look)?;
    let shown = show_session(&view, title, look);
    let _ = tmux_ok(&["kill-session", "-t", &format!("={view}")]);
    shown
}

/// A detached tmux session `view` in `dir`, the size of the popup that
/// will show it, running `command` or else your shell.
fn new_view(view: &str, dir: &Path, command: Option<&str>, look: &PopupLook) -> Result<()> {
    // tmux expands formats in the start directory, and a folder name is not
    // ours to trust. The command is run as written.
    let dir = format_literal(&dir.to_string_lossy());
    let (w, h) = (
        look.width.saturating_sub(2).max(1).to_string(),
        look.height.saturating_sub(2).max(1).to_string(),
    );
    let mut args = vec![
        "new-session",
        "-d",
        "-s",
        view,
        "-c",
        &dir,
        "-x",
        &w,
        "-y",
        &h,
    ];
    args.extend(command);
    tmux_ok(&args)
}

/// Startup files for the popup's zsh: they load the user's own, then put
/// `typed` on the command line with `print -z`, once.
fn write_zsh_files(dir: &Path, typed: &str) -> Result<()> {
    crate::ipc::ensure_private_dir(dir)?;
    let q = shell_quote(&dir.to_string_lossy());
    std::fs::write(
        dir.join(".zshenv"),
        format!(
            "# Written by aq for its ! shell: your own startup files, then the\n\
             # command Claude suggested, typed in.\n\
             ZDOTDIR=$AQ_ZDOTDIR\n\
             [[ -r $ZDOTDIR/.zshenv ]] && source $ZDOTDIR/.zshenv\n\
             AQ_ZDOTDIR=$ZDOTDIR\n\
             ZDOTDIR={q}\n"
        ),
    )?;
    std::fs::write(
        dir.join(".zshrc"),
        format!(
            "ZDOTDIR=$AQ_ZDOTDIR\n\
             unset AQ_ZDOTDIR\n\
             [[ -r $ZDOTDIR/.zshrc ]] && source $ZDOTDIR/.zshrc\n\
             if [[ -r {q}/typed ]]; then\n  \
               print -z -- \"$(<{q}/typed)\"\n  \
               rm -f {q}/typed\n\
             fi\n"
        ),
    )?;
    std::fs::write(dir.join("typed"), typed)?;
    Ok(())
}

/// `s` in single quotes for `sh`.
pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `claude` in a new tmux window in `dir`, left in the background, with
/// `prompt` as its first message. With `worktree`, Claude makes a git
/// worktree of `dir`'s repository and works there. The command goes through
/// the shell, so `claude` is found as in your own windows; the prompt is
/// quoted for it.
/// Returns the new window's pane.
pub fn new_session(
    agent: AgentKind,
    dir: &Path,
    prompt: Option<&str>,
    worktree: bool,
) -> Result<String> {
    let command = start_command(agent, prompt, worktree);
    let mut cmd = Command::new("tmux");
    cmd.args(["new-window", "-d", "-P", "-F", "#{pane_id}", "-c"])
        // The start directory is expanded as a format; the command is not.
        .arg(format_literal(&dir.to_string_lossy()))
        .arg(command);
    let (status, out, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux new-window")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(out.trim().to_string())
}

/// Starts `claude` in `dir` as a new window of aq's own tmux session,
/// named after `dir` and tagged with workspace `group`; `system` is added
/// to its system prompt. Returns the pane. `-d` leaves you where you are.
pub fn new_session_in(agent: AgentKind, group: &str, dir: &Path, system: &str) -> Result<String> {
    let start = start_command(agent, None, false);
    let command = match agent {
        AgentKind::Claude => format!("{start} --append-system-prompt {}", shell_quote(system)),
        // Codex takes more instructions as a config value, written as TOML.
        AgentKind::Codex => {
            let toml = serde_json::Value::from(system).to_string();
            format!(
                "{start} -c {}",
                shell_quote(&format!("developer_instructions={toml}"))
            )
        }
        AgentKind::Pi => format!("{start} --append-system-prompt {}", shell_quote(system)),
        AgentKind::Antigravity => start,
    };
    let mut cmd = Command::new("tmux");
    cmd.args(["new-window", "-d"]);
    if let Some(name) = dir.file_name() {
        // The name is expanded as a format, like the start directory.
        cmd.arg("-n").arg(format_literal(&name.to_string_lossy()));
    }
    cmd.args(["-P", "-F", "#{pane_id}", "-c"])
        .arg(format_literal(&dir.to_string_lossy()))
        .arg(command);
    let (status, out, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux new-window")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    let pane = out.trim().to_string();
    tag_group(&pane, group)?;
    Ok(pane)
}

/// Tags the window of `pane` with workspace `group`, so the sessions view
/// gives the group's windows a row of their own.
fn tag_group(pane: &str, group: &str) -> Result<()> {
    tmux_ok(&["set-option", "-w", "-t", pane, GROUP_OPTION, group])
}

/// The window option that names a window's workspace.
const GROUP_OPTION: &str = "@aq-group";

/// The command that resumes saved session `s`.
fn resume_command(s: &crate::persist::OpenSession) -> Result<String> {
    let id = shell_quote(&s.session_id);
    Ok(match s.agent {
        AgentKind::Claude => format!("claude --resume {id}"),
        AgentKind::Codex => format!("codex resume {id}"),
        AgentKind::Pi => format!("pi --session {id}"),
        AgentKind::Antigravity => format!("agy --conversation {id}"),
    })
}

/// Starts a saved session again with `claude --resume`, in a window of its
/// old name in its old tmux session, tagged with its old workspace.
pub fn resume_in(s: &crate::persist::OpenSession) -> Result<String> {
    let command = resume_command(s)?;
    let pane = window_in(&s.tmux_session, Some(&s.window), &s.dir, &command)?;
    if !s.group.is_empty() {
        tag_group(&pane, &s.group)?;
    }
    Ok(pane)
}

/// Restarts session `s`, whose agent is process `pid`, in its own `pane`:
/// the agent stops and the same conversation resumes, so it starts on the
/// program, settings and hooks as they are now. The pane keeps its place
/// and id. An agent started from a shell gets a shell back when it ends.
pub fn restart_in(pane: &str, pid: u32, s: &crate::persist::OpenSession) -> Result<()> {
    respawn(pane, pid, &s.dir, resume_command(s)?)
}

/// `restart_in` after a login. With `carry_on`, the session is told to go
/// on with its last prompt. One with no conversation yet starts anew.
pub fn restart_logged_in(
    pane: &str,
    pid: u32,
    s: &crate::persist::OpenSession,
    carry_on: bool,
) -> Result<()> {
    let command = if crate::transcript::find(&s.session_id).is_none() {
        start_command(s.agent, None, false)
    } else if carry_on {
        with_prompt(s.agent, resume_command(s)?, crate::login::CARRY_ON)
    } else {
        resume_command(s)?
    };
    respawn(pane, pid, &s.dir, command)
}

/// Runs the command that logs in to `kind` in a popup over aq. Returns
/// whether it logged in: not if it failed or the popup was closed first.
pub fn popup_login(kind: AgentKind, provider: Option<&str>, look: &PopupLook) -> Result<bool> {
    anyhow::ensure!(
        crate::config::on_path(kind.program()),
        "{} is not installed or is not on PATH",
        kind.program()
    );
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let headless = set("SSH_CONNECTION")
        || (cfg!(target_os = "linux") && !set("DISPLAY") && !set("WAYLAND_DISPLAY"));
    // The popup does not pass on how its command ended.
    let done = crate::config::paths()
        .socket
        .with_file_name(format!("login-{}", std::process::id()));
    let _ = std::fs::remove_file(&done);
    let script = format!(
        "if {{ {}; }}; then : > {}; else \
         printf '\\nNot logged in. Press Enter to close.'; read -r _; fi",
        crate::login::command(kind, provider, headless),
        shell_quote(&done.to_string_lossy()),
    );
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
    popup(
        &home,
        &format!("Log in to {}", kind.product()),
        Some(&format!("sh -c {}", shell_quote(&script))),
        look,
    )?;
    Ok(std::fs::remove_file(&done).is_ok())
}

/// Runs `command` in `pane` in place of the agent, process `pid`, there.
fn respawn(pane: &str, pid: u32, dir: &Path, mut command: String) -> Result<()> {
    let pane_pid = display(pane, "#{pane_pid}").and_then(|p| p.parse::<u32>().ok());
    if pane_pid.is_some_and(|p| p != pid) {
        command.push_str("; exec \"${SHELL:-/bin/sh}\"");
    }
    let mut cmd = Command::new("tmux");
    cmd.args(["respawn-pane", "-k", "-t", pane, "-c"])
        .arg(format_literal(&dir.to_string_lossy()))
        .arg(command);
    let (status, _, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux respawn-pane")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// Opens session `from`'s work in agent `to`, in a new window beside it,
/// tagged with its workspace, and leaves you where you are; `from` keeps
/// running. In a git repo with a commit, Claude Code and Codex start in a
/// worktree of their own. Returns whether it did.
pub fn handoff_in(from: &crate::persist::OpenSession, to: AgentKind) -> Result<bool> {
    anyhow::ensure!(
        crate::config::on_path(to.program()),
        "{} is not installed or is not on PATH",
        to.program()
    );
    let worktree = to.makes_worktrees() && has_commit(&from.dir);
    let command = handoff_command(from, to, worktree)?;
    let name = format!("{}-{}", from.window, to.program());
    let pane = window_in(&from.tmux_session, Some(&name), &from.dir, &command)?;
    if !from.group.is_empty() {
        tag_group(&pane, &from.group)?;
    }
    Ok(worktree)
}

/// `dir` is in a git repo with at least one commit, which a worktree needs.
fn has_commit(dir: &Path) -> bool {
    let mut git = Command::new("git");
    git.arg("-C")
        .arg(dir)
        .args(["rev-parse", "--verify", "-q", "HEAD^{commit}"]);
    super::run_for(git, "", TMUX_TIMEOUT).is_ok_and(|(status, _, _)| status.success())
}

/// The command that starts `to` on session `from`'s work, in a worktree of
/// its own with `worktree`. An agent forks its own kind's conversation;
/// another agent starts with the recent conversation and where the whole
/// transcript is.
fn handoff_command(
    from: &crate::persist::OpenSession,
    to: AgentKind,
    worktree: bool,
) -> Result<String> {
    let id = shell_quote(&from.session_id);
    // Last, or what follows would be taken as the worktree's name.
    let flag = if worktree { " --worktree" } else { "" };
    if from.agent == to {
        // Antigravity has no fork: it gets the latest turns, as another
        // agent does.
        let fork = match to {
            AgentKind::Claude => Some(format!("claude --resume {id} --fork-session{flag}")),
            AgentKind::Codex => Some(format!("codex fork {id}{flag}")),
            AgentKind::Pi => Some(format!("pi --fork {id}")),
            AgentKind::Antigravity => None,
        };
        if let Some(fork) = fork {
            return Ok(fork);
        }
    }
    let path = crate::transcript::find(&from.session_id)
        .ok_or_else(|| anyhow::anyhow!("no transcript found for {}", from.window))?;
    let said = crate::transcript::conversation(&path)
        .with_context(|| format!("reading {}", path.display()))?;
    let old = worktree.then_some(from.dir.as_path());
    let prompt = crate::transcript::handoff_prompt(from.agent, &path, &said, old);
    Ok(start_command(to, Some(&prompt), worktree))
}

/// Runs `command` in `dir` in tmux session `session`, as a new window
/// named `name`, or as the session's first if there is no such session.
fn window_in(session: &str, name: Option<&str>, dir: &Path, command: &str) -> Result<String> {
    let exact = format!("={session}");
    let mut has = Command::new("tmux");
    has.args(["has-session", "-t", &exact]);
    let (status, _, _) =
        super::run_for(has, "", TMUX_TIMEOUT).context("running tmux has-session")?;
    let mut cmd = Command::new("tmux");
    if status.success() {
        cmd.args(["new-window", "-d", "-t", &format!("{exact}:")]);
    } else {
        cmd.args(["new-session", "-d", "-s", session]);
    }
    // The name is expanded as a format, like the start directory.
    if let Some(name) = name {
        cmd.arg("-n").arg(format_literal(name));
    }
    cmd.args(["-P", "-F", "#{pane_id}", "-c"])
        .arg(format_literal(&dir.to_string_lossy()))
        .arg(command);
    let (status, out, err) = super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(out.trim().to_string())
}

/// The second option of the menu Claude Code shows on its first start in a
/// folder nobody has trusted. Its hooks do not run until it is answered.
const TRUST_PROMPT: &str = "Yes, I trust this folder";

/// The banner Claude Code shows once it is past the trust menu, or never
/// showed it.
const STARTED: &str = "Claude Code v";

/// How long a new session has to show its banner or the trust menu.
const START_WAIT: Duration = Duration::from_secs(10);

/// What a new session's screen says about the trust menu: `Some(true)`
/// while it asks, `Some(false)` once Claude Code is past it, `None` while
/// it is still starting.
fn asks_for_trust(screen: &str) -> Option<bool> {
    if screen.contains(TRUST_PROMPT) || screen.contains(CODEX_TRUST_PROMPT) {
        Some(true)
    } else if screen.contains(STARTED) || screen.contains(CODEX_STARTED) {
        Some(false)
    } else {
        None
    }
}

/// The first option of the menu Codex shows on its first start in a folder
/// nobody has trusted; the cursor starts on it.
const CODEX_TRUST_PROMPT: &str = "Trust and continue";

/// The banner Codex shows once it is past its first menus.
const CODEX_STARTED: &str = "OpenAI Codex (v";

/// Watches a new session's `pane` until Claude Code starts; true if it
/// stops to ask whether to trust the folder.
pub fn waits_for_trust(pane: &str) -> Result<bool> {
    let until = Instant::now() + START_WAIT;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
        if let Some(asks) = asks_for_trust(&capture_pane(pane, &[])?) {
            return Ok(asks);
        }
    }
    Ok(false)
}

/// The tmux pane that `pid` runs in, found from its parents. A session
/// that Claude Code moved into a background process has lost `$TMUX_PANE`.
pub fn pane_of_process(pid: u32) -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["list-panes", "-a", "-F", "#{pane_pid} #{pane_id}"]);
    let (status, out, _) = super::run_for(cmd, "", TMUX_TIMEOUT).ok()?;
    if !status.success() {
        return None;
    }
    pane_holding(&out, pid, super::is_ancestor)
}

/// Of `list-panes` lines of pane pid and id, the pane whose process is
/// `pid` or one of its parents.
fn pane_holding(panes: &str, pid: u32, is_ancestor: impl Fn(u32, u32) -> bool) -> Option<String> {
    panes.lines().find_map(|line| {
        let (pane_pid, id) = line.split_once(' ')?;
        let pane_pid: u32 = pane_pid.parse().ok()?;
        (pane_pid == pid || is_ancestor(pane_pid, pid)).then(|| id.to_string())
    })
}

/// Answers the trust menu in `pane` with yes. Number keys do not pick in
/// that menu; the cursor starts on "No, exit".
pub fn trust_folder(pane: &str) -> Result<()> {
    let screen = capture_pane(pane, &[])?;
    anyhow::ensure!(
        asks_for_trust(&screen) == Some(true),
        "it no longer asks to trust its folder"
    );
    let mut cmd = Command::new("tmux");
    cmd.args(["send-keys", "-t", pane]);
    // Codex's cursor starts on yes.
    if !screen.contains(CODEX_TRUST_PROMPT) {
        cmd.arg("Down");
    }
    cmd.arg("Enter");
    let (status, _, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux send-keys")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// `command`, which starts or resumes `agent`, with its first `prompt`.
fn with_prompt(agent: AgentKind, mut command: String, prompt: &str) -> String {
    command.push_str(match agent {
        AgentKind::Claude | AgentKind::Codex | AgentKind::Pi => " ",
        // It refuses a prompt without the flag.
        AgentKind::Antigravity => " --prompt-interactive ",
    });
    command.push_str(&shell_quote(prompt));
    command
}

/// The flag comes last: it takes an optional name, and would take a prompt
/// after it as one.
fn start_command(agent: AgentKind, prompt: Option<&str>, worktree: bool) -> String {
    let mut command = agent.program().to_string();
    if let Some(p) = prompt {
        command = with_prompt(agent, command, p);
    }
    if worktree {
        command.push_str(" --worktree");
    }
    command
}

/// Puts `text` in the tmux buffer and, through `-w`, the clipboard. It
/// also hands `text` to tmux's `copy-command`, if one is set, as tmux does
/// with a copy-mode selection: where tmux's own clipboard writes do not
/// reach the terminal, that command is how a copy gets there.
pub fn copy(text: &str) -> Result<()> {
    let mut cmd = Command::new("tmux");
    cmd.args(["load-buffer", "-w", "-"]);
    let (status, _, err) =
        super::run_for(cmd, text, TMUX_TIMEOUT).context("running tmux load-buffer")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    if let Some(command) = copy_command() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &command]);
        let (status, _, err) =
            super::run_for(cmd, text, TMUX_TIMEOUT).context("running tmux's copy-command")?;
        anyhow::ensure!(status.success(), "copy-command: {}", err.trim());
    }
    Ok(())
}

/// tmux's `copy-command`, if it is set.
fn copy_command() -> Option<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(["show-options", "-gv", "copy-command"]);
    let (status, out, _) = super::run_for(cmd, "", TMUX_TIMEOUT).ok()?;
    let command = out.trim();
    (status.success() && !command.is_empty()).then(|| command.to_string())
}

/// `text` for a tmux format, taken as written: a window name can be set by
/// the program in it, a folder can be named anything, and `#(...)` in a
/// format runs a command.
fn format_literal(text: &str) -> String {
    text.replace('#', "##")
}

/// Presses Escape in `pane`, which stops a Claude Code turn.
pub fn press_escape(pane: &str, server: &[&str]) -> Result<()> {
    press(pane, "Escape", server)
}

/// Presses Ctrl-L in `pane`, which makes Claude Code draw its screen again.
pub fn press_redraw(pane: &str, server: &[&str]) -> Result<()> {
    press(pane, "C-l", server)
}

fn press(pane: &str, key: &str, server: &[&str]) -> Result<()> {
    let mut cmd = Command::new("tmux");
    cmd.args(server).args(["send-keys", "-t", pane, key]);
    let (status, _, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux send-keys")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// Picks option `choice` of `menu` in `pane`: moves the cursor there and
/// presses Enter. Nothing is pressed unless the screen still shows the
/// same menu, so a key never lands in something else.
pub fn pick_menu(pane: &str, menu: &super::ScreenMenu, choice: usize) -> Result<()> {
    // Whichever agent draws it: only the very menu that was shown counts.
    let screen = capture_pane(pane, &[])?;
    let now = AgentKind::ALL
        .into_iter()
        .filter_map(|kind| super::read_menu_of(kind, &screen))
        .find(|m| m.question == menu.question && m.options == menu.options);
    let Some(now) = now else {
        anyhow::bail!("the menu is no longer on its screen");
    };
    anyhow::ensure!(choice < now.options.len(), "no option {}", choice + 1);
    let key = if choice > now.cursor { "Down" } else { "Up" };
    let moves = choice.abs_diff(now.cursor);
    let mut cmd = Command::new("tmux");
    cmd.args(["send-keys", "-t", pane]);
    for _ in 0..moves {
        cmd.arg(key);
    }
    cmd.arg("Enter");
    let (status, _, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux send-keys")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(())
}

/// The heading of the menu Claude Code shows when `/model` is sent to a
/// session with history: the new model has to re-read it.
const SWITCH_MODEL_MENU: &str = "Switch model?";

/// What Claude Code prints once the model is switched.
const MODEL_IS_SET: &str = "Set model to";

/// How long to watch for the menu after `/model` is sent.
const SWITCH_MODEL_WAIT: Duration = Duration::from_secs(3);

/// After `/model` was sent to `pane`: says yes to Claude Code's "Switch
/// model?" menu if it comes up, since the model was already picked in aq.
/// Its first option, yes, is the one Enter takes. `before` is the pane's
/// screen from before the send: a new "Set model to" line means no menu.
pub fn confirm_model_switch(pane: &str, before: &str, server: &[&str]) -> Result<()> {
    let set = |screen: &str| screen.matches(MODEL_IS_SET).count();
    let until = Instant::now() + SWITCH_MODEL_WAIT;
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(150));
        let screen = capture_pane(pane, server)?;
        if screen.contains(SWITCH_MODEL_MENU) {
            return press(pane, "Enter", server);
        }
        if set(&screen) != set(before) {
            break;
        }
    }
    Ok(())
}

/// Claude Code's permission modes in the order Shift+Tab cycles them, each
/// with what its footer shows while it is on, mark included. Bypass permissions is
/// left out: it is only in the cycle when Claude was started with it.
pub const PERMISSION_MODES: [(&str, &str); 4] = [
    ("auto", "⏵⏵ auto mode on"),
    ("manual", "⏸ manual mode on"),
    ("accept edits", "⏵⏵ accept edits on"),
    ("plan", "⏸ plan mode on"),
];

/// How many of a screen's last non-blank rows are its footer.
const FOOTER_ROWS: usize = 3;

/// The permission mode `screen`'s footer shows, if it shows one. Only the
/// last rows are read, lowest first, so the same words higher up in the
/// conversation do not count.
pub fn permission_mode_on(screen: &str) -> Option<&'static str> {
    screen
        .lines()
        .filter(|l| !l.trim().is_empty())
        .rev()
        .take(FOOTER_ROWS)
        .find_map(|l| {
            PERMISSION_MODES
                .iter()
                .find(|(_, shown)| l.contains(shown))
                .map(|(mode, _)| *mode)
        })
}

/// How long to wait for the footer to change after Shift+Tab.
const MODE_CHANGE_WAIT: Duration = Duration::from_millis(1500);

/// Presses Shift+Tab in `pane` until its footer shows `mode`: at most once
/// round the cycle, each press waiting for the footer to change.
pub fn set_permission_mode(pane: &str, mode: &str, server: &[&str]) -> Result<()> {
    cycle_to(
        mode,
        || capture_pane(pane, server),
        || press(pane, "BTab", server),
        MODE_CHANGE_WAIT,
    )
}

fn cycle_to(
    mode: &str,
    mut read: impl FnMut() -> Result<String>,
    mut shift_tab: impl FnMut() -> Result<()>,
    wait: Duration,
) -> Result<()> {
    let mut now = permission_mode_on(&read()?).context(
        "its footer shows no permission mode; a menu may be open, or this Claude Code is too old",
    )?;
    for _ in 0..=PERMISSION_MODES.len() {
        if now == mode {
            return Ok(());
        }
        shift_tab()?;
        let until = Instant::now() + wait;
        let before = now;
        while now == before && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(m) = permission_mode_on(&read()?) {
                now = m;
            }
        }
        anyhow::ensure!(now != before, "Shift+Tab did not change its mode");
    }
    anyhow::bail!("{mode} mode is not in its Shift+Tab cycle")
}

/// The text on `pane`'s screen, one line per screen row. `server` are the
/// tmux arguments that pick the server; empty means the default one.
pub fn capture_pane(pane: &str, server: &[&str]) -> Result<String> {
    let mut cmd = Command::new("tmux");
    cmd.args(server).args(["capture-pane", "-p", "-t", pane]);
    let (status, out, err) =
        super::run_for(cmd, "", TMUX_TIMEOUT).context("running tmux capture-pane")?;
    anyhow::ensure!(status.success(), "{}", err.trim());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::{AgentStatus, parse_agents_json};
    use super::*;

    #[test]
    fn claude_panes_no_session_is_in_are_found() {
        let panes = parse_list_panes(
            "main|1|api||%1|10|claude|/w/api|\nmain|2|new||%2|20|claude|/w/new|\nmain|3|sh||%3|30|zsh|/w|\n",
        );
        let menu = crate::agents::ScreenMenu {
            question: vec!["Accessing workspace:".into()],
            options: vec!["No, exit".into(), "Yes, I trust this folder".into()],
            cursor: 0,
        };
        let listed = vec![asking_agent(&panes[0], Some(menu.clone()))];
        let found: Vec<&str> = unlisted(&panes, &listed, agent_in)
            .iter()
            .map(|(p, _)| p.pane_id.as_str())
            .collect();
        assert_eq!(found, ["%2"]);
        let agent = asking_agent(&panes[1], Some(menu));
        assert_eq!(agent.id.pid, 20);
        assert!(agent.session_id.is_empty() && !agent.waiting);
    }

    #[test]
    fn popup_flags_place_it_over_aqs_pane_with_tmux_counting_y_from_below() {
        let look = PopupLook {
            x: 10,
            y: 2,
            width: 80,
            height: 20,
            border: "#45475a".into(),
            bg: "#181825".into(),
            fg: "#cdd6f4".into(),
            key: "#89dceb".into(),
            dim: "#6c7086".into(),
        };
        assert_eq!(
            look.args((5, 1)),
            [
                "-b",
                "rounded",
                "-S",
                "fg=#45475a,bg=#181825",
                "-s",
                "bg=#181825,fg=#cdd6f4",
                "-x",
                "15",
                "-y",
                "23",
                "-w",
                "80",
                "-h",
                "20"
            ]
        );
    }

    #[test]
    fn what_a_btw_popup_left_behind_is_seen() {
        let rule = "─".repeat(20);
        let panel = "▔▔▔▔\n    /btw what is 2+2?\n      Four\n    ↑/↓ to scroll · c to copy · f to fork · Esc to close\n";
        let answering = "▔▔▔▔\n    /btw explain ownership\n      ✽ Answering…\n    ⇧←/→ to browse · x to clear history · Esc to close\n\n";
        let typed = format!("{rule}\n❯\u{a0}/btw [question]\n{rule}\n  -- INSERT --\n");
        let own = format!("{rule}\n❯ /btw why is the build slow?\n{rule}\n");
        let idle = format!("{rule}\n❯ \n{rule}\n  Esc to close is not a footer here\n");
        assert_eq!(btw_panel(panel), BtwPanel::Answered);
        // While the session works the footer is longer and wraps.
        let wrapped = "▔▔▔▔\n    /btw what is 2+2?\n      Four\n  ↑/↓ to scroll · ⇧←/→ to browse · c to copy · f to fork · x to clear history · Esc to\n  close\n";
        assert_eq!(btw_panel(wrapped), BtwPanel::Answered);
        let copied = wrapped.replace("c to copy", "Copied to clipboard");
        assert_eq!(slash_left(&copied, "/btw"), SlashLeft::Panel);
        let lower = "▔▔▔▔\n  /btw what is 2+2?\n    4.\n  c to copy · f to fork · esc to close\n";
        assert_eq!(btw_panel(lower), BtwPanel::Answered);
        assert_eq!(btw_panel(answering), BtwPanel::Answering);
        assert_eq!(btw_panel(&typed), BtwPanel::Closed);
        let btw_left = |s: &str| slash_left(s, "/btw");
        assert_eq!(btw_left(panel), SlashLeft::Panel);
        assert_eq!(btw_left(answering), SlashLeft::Panel);
        assert_eq!(btw_left(&typed), SlashLeft::Typed);
        assert_eq!(
            btw_left(&own),
            SlashLeft::Nothing,
            "a question you typed stays"
        );
        assert_eq!(btw_left(&idle), SlashLeft::Nothing);
    }

    #[test]
    fn what_an_mcp_popup_left_behind_is_seen() {
        let rule = "─".repeat(20);
        let list = "▔▔▔▔\n  MCP servers\n  24 servers\n  ❯ ✔ playwright   25 tools\n  ↑/↓ to navigate · Enter to view · Esc to close\n";
        let server = "▔▔▔▔\n  playwright\n  MCP server\n  Status: ✔ connected\n  ❯ View tools\n  ↑/↓ to navigate · Enter to select · Esc to go back\n";
        let typed = format!(
            "{rule}\n❯ /mcp  [reconnect (<server>|all)|enable|disable [<server>|all]]\n{rule}\n"
        );
        let own = format!("{rule}\n❯ /mcp reconnect twenty\n{rule}\n");
        let mcp_left = |s: &str| slash_left(s, "/mcp");
        assert_eq!(mcp_left(list), SlashLeft::Panel);
        assert_eq!(mcp_left(server), SlashLeft::Panel);
        assert_eq!(mcp_left(&typed), SlashLeft::Typed);
        assert_eq!(mcp_left(&own), SlashLeft::Nothing);
        assert_eq!(slash_left(list, "/btw"), SlashLeft::Nothing);
        assert_eq!(
            mcp_left(&list.to_lowercase().replace("mcp s", "MCP s")),
            SlashLeft::Panel
        );
    }

    #[test]
    fn a_question_is_sent_only_when_the_box_holds_all_of_it() {
        let rule = "─".repeat(20);
        let screen = |held: &str| format!("{rule}\n❯ {held}\n{rule}\n");
        let asked = "/btw what's the URL?";
        assert!(box_holds(&screen(asked), asked));
        assert!(box_holds(&screen("/btw what's\n  the URL?"), asked));
        // What vim's NORMAL mode left of it, and a long paste folded up.
        assert!(!box_holds(&screen("t's the URL?"), asked));
        assert!(!box_holds(&screen("[Pasted text #1]"), asked));
        assert!(!box_holds(&screen(""), asked));
    }

    #[test]
    fn a_new_session_is_seen_asking_for_trust_or_past_it() {
        let asking = " Accessing workspace:\n /w/new\n ❯ No, exit\n   Yes, I trust this folder\n";
        assert_eq!(asks_for_trust(asking), Some(true));
        assert_eq!(
            asks_for_trust(" ▐▛███▛█   Claude Code v2.1.322\n❯ \n"),
            Some(false)
        );
        assert_eq!(asks_for_trust(""), None, "still starting");
    }

    #[test]
    fn a_new_session_command_ends_with_the_worktree_flag() {
        assert_eq!(start_command(AgentKind::Claude, None, false), "claude");
        assert_eq!(
            start_command(AgentKind::Claude, Some("it's on"), false),
            r"claude 'it'\''s on'"
        );
        // After the prompt, or the prompt would be taken as the worktree's name.
        assert_eq!(
            start_command(AgentKind::Claude, Some("fix it"), true),
            "claude 'fix it' --worktree"
        );
        assert_eq!(
            start_command(AgentKind::Claude, None, true),
            "claude --worktree"
        );
        assert_eq!(
            start_command(AgentKind::Codex, Some("fix it"), true),
            "codex 'fix it' --worktree"
        );
        assert_eq!(
            start_command(AgentKind::Antigravity, Some("fix it"), false),
            "agy --prompt-interactive 'fix it'"
        );
    }

    #[test]
    fn the_permission_mode_is_read_from_the_footer_only() {
        let footer = |f: &str| {
            format!(
                "● talk about ⏵⏵ auto mode on\n\n────\n> \n────\n  repo Opus\n  -- INSERT -- {f}\n\n"
            )
        };
        assert_eq!(
            permission_mode_on(&footer("⏵⏵ accept edits on (shift+tab to cycle)")),
            Some("accept edits")
        );
        assert_eq!(
            permission_mode_on(&footer("⏸ manual mode on")),
            Some("manual")
        );
        assert_eq!(permission_mode_on(&footer("? for shortcuts")), None);
    }

    #[test]
    fn shift_tab_is_pressed_until_the_mode_shows() {
        use std::cell::Cell;
        let at = Cell::new(0);
        let screen = || {
            Ok(format!(
                "  {} (shift+tab to cycle)",
                PERMISSION_MODES[at.get() % 4].1
            ))
        };
        let press = || {
            at.set(at.get() + 1);
            Ok(())
        };
        cycle_to("plan", screen, press, Duration::from_millis(50)).unwrap();
        assert_eq!(at.get(), 3, "auto, manual, accept edits, plan");
        // Already there: no press.
        cycle_to("plan", screen, press, Duration::from_millis(50)).unwrap();
        assert_eq!(at.get(), 3);
        // A footer that never changes gives up after one press.
        let stuck = || Ok("  ⏵⏵ auto mode on".to_string());
        let err = cycle_to("plan", stuck, || Ok(()), Duration::from_millis(50)).unwrap_err();
        assert!(err.to_string().contains("did not change"));
    }

    #[test]
    fn the_popup_table_gets_roots_mouse_keys() {
        let root = "bind-key -T root MouseDrag1Pane if-shell -F \"#{pane_in_mode}\" { send-keys -M } { copy-mode -M }\n\
                    bind-key -T root C-b send-prefix\n\
                    bind-key -T root M-MouseDown3Pane display-menu\n\
                    bind-key -T root DoubleClick1Pane select-pane -t =\n";
        assert_eq!(
            super::mouse_keys(root),
            "bind-key -T aq-popup MouseDrag1Pane if-shell -F \"#{pane_in_mode}\" { send-keys -M } { copy-mode -M }\n\
             bind-key -T aq-popup M-MouseDown3Pane display-menu\n\
             bind-key -T aq-popup DoubleClick1Pane select-pane -t =\n"
        );
    }

    #[test]
    fn shell_quote_survives_quotes() {
        assert_eq!(super::shell_quote("it's"), r"'it'\''s'");
    }

    #[test]
    fn a_handoff_to_the_same_agent_forks_its_conversation() {
        let from = |agent| crate::persist::OpenSession {
            tmux_session: "main".into(),
            group: String::new(),
            window: "api".into(),
            dir: PathBuf::from("/w/api"),
            session_id: "s-1".into(),
            agent,
        };
        assert_eq!(
            super::handoff_command(&from(AgentKind::Claude), AgentKind::Claude, false).unwrap(),
            "claude --resume 's-1' --fork-session"
        );
        assert_eq!(
            super::handoff_command(&from(AgentKind::Codex), AgentKind::Codex, false).unwrap(),
            "codex fork 's-1'"
        );
        // In a repo with a commit: a worktree of its own, the flag last.
        assert_eq!(
            super::handoff_command(&from(AgentKind::Claude), AgentKind::Claude, true).unwrap(),
            "claude --resume 's-1' --fork-session --worktree"
        );
        assert_eq!(
            super::handoff_command(&from(AgentKind::Codex), AgentKind::Codex, true).unwrap(),
            "codex fork 's-1' --worktree"
        );
    }

    #[test]
    fn a_worktree_needs_a_repo_with_a_commit() {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        assert!(!super::has_commit(dir.path()), "not a repo");
        git(&["init", "-q"]);
        assert!(!super::has_commit(dir.path()), "no commit yet");
        git(&["commit", "-q", "--allow-empty", "-m", "start"]);
        assert!(super::has_commit(dir.path()));
    }

    /// zsh in a private tmux server, with a bare home so your own startup
    /// files stay out of it: the command is typed at the prompt, not run.
    #[test]
    fn zsh_comes_up_with_the_command_typed_in() {
        if Command::new("zsh").arg("-c").arg("true").output().is_err() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let (dir, home) = (root.path().join("aq-shell"), root.path().join("home"));
        std::fs::create_dir(&home).unwrap();
        // A short prompt: the default one has the host name, which on a CI
        // runner is long enough to wrap the command onto a second line.
        std::fs::write(home.join(".zshrc"), "PROMPT='%# '\n").unwrap();
        // The system's zshrc (Ubuntu's runs compinit, which can stop to ask
        // about folder permissions) stays out too.
        std::fs::write(home.join(".zshenv"), "unsetopt GLOBAL_RCS\n").unwrap();
        super::write_zsh_files(&dir, "touch ran && echo 'it''s'").unwrap();
        let socket = format!("aq-zsh-{}", std::process::id());
        let tmux = |args: &[&str]| {
            Command::new("tmux")
                .env_remove("TMUX")
                .args(["-L", &socket, "-f", "/dev/null"])
                .args(args)
                .output()
                .unwrap()
        };
        let start = format!(
            "env ZDOTDIR={} AQ_ZDOTDIR={} zsh",
            super::shell_quote(&dir.to_string_lossy()),
            super::shell_quote(&home.to_string_lossy())
        );
        tmux(&[
            "new-session",
            "-d",
            "-x",
            "80",
            "-y",
            "5",
            "-c",
            &root.path().to_string_lossy(),
            &start,
        ]);
        let mut screen = String::new();
        for _ in 0..100 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            screen = String::from_utf8_lossy(&tmux(&["capture-pane", "-p"]).stdout).into_owned();
            if screen.contains("touch ran") {
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        tmux(&["kill-server"]);
        assert!(screen.contains("touch ran && echo 'it''s'"), "{screen}");
        assert!(!root.path().join("ran").exists(), "it ran");
        assert!(!dir.join("typed").exists(), "typed once only");
    }

    #[test]
    fn a_project_has_one_shell_and_only_one_command_is_typed_as_keys() {
        use std::path::Path;
        let api = super::shell_session(Path::new("/w/api"));
        assert_eq!(api, super::shell_session(Path::new("/w/api")));
        assert_ne!(api, super::shell_session(Path::new("/w/web")));
        assert!(
            api.starts_with(super::POPUP_PREFIX),
            "kept off the sessions list"
        );
        assert!(!api.contains(['.', ':']), "a name tmux takes: {api}");
        assert_eq!(
            super::one_line("sudo apt install \\\n    jq").as_deref(),
            Some("sudo apt install     jq")
        );
        assert_eq!(super::one_line("make\nsudo make install"), None);
    }

    #[test]
    fn popup_title_cannot_run_a_command() {
        assert_eq!(
            super::format_literal(" shell in #(touch x) "),
            " shell in ##(touch x) "
        );
    }

    #[test]
    fn popup_titles_match_aqs_windows() {
        let look = PopupLook {
            x: 0,
            y: 0,
            width: 80,
            height: 20,
            border: "#7aa2f7".into(),
            bg: "#16161e".into(),
            fg: "#c0caf5".into(),
            key: "#7dcfff".into(),
            dim: "#565f89".into(),
        };
        assert_eq!(
            look.title(" Shell in #(x) "),
            "#[fg=#7aa2f7,bold] Shell in ##(x) #[default]#[align=right]\
             #[fg=#7dcfff,bold] Ctrl-Q#[default]#[fg=#565f89] close "
        );
    }

    #[test]
    fn strip_controls_keeps_only_newline_and_tab() {
        assert_eq!(
            strip_controls("a\x1b[201~b\x1bc\r\0d\u{9b}31m\u{80}\u{9f}e\x7f"),
            "a[201~bcd31me"
        );
        assert_eq!(
            strip_controls("line one\n\tindented, ünïcode\nend"),
            "line one\n\tindented, ünïcode\nend"
        );
    }

    #[test]
    fn parses_pane_lines() {
        let panes = parse_list_panes(include_str!("../../tests/fixtures/list-panes.txt"));
        assert_eq!(panes.len(), 8);
        let p54 = panes.iter().find(|p| p.pane_id == "%54").unwrap();
        assert_eq!(p54.cwd, PathBuf::from("/home/saman/.local/share/chezmoi"));
        assert!(!p54.waiting);
        assert_eq!(p54.window_index, 6);
        assert!(panes.iter().find(|p| p.pane_id == "%12").unwrap().waiting);
        assert_eq!(panes[7].command, "bash");
    }

    #[test]
    fn pipe_in_path_survives() {
        let panes = parse_list_panes("main|1|w||%1|42|claude|/home/a|b/c|1\n");
        assert_eq!(panes.len(), 1);
        assert_eq!(panes[0].cwd, PathBuf::from("/home/a|b/c"));
        assert!(panes[0].waiting);
        let panes = parse_list_panes("main|1|w||%1|42|claude|/home/a|b/c|\n");
        assert_eq!(panes[0].cwd, PathBuf::from("/home/a|b/c"));
        assert!(!panes[0].waiting);
    }

    #[test]
    fn a_windows_workspace_tag_is_read() {
        let panes = parse_list_panes(
            "main|4|api|billing|%1|42|claude|/w/billing/api|\nmain|5|web||%2|43|claude|/w/web|\n",
        );
        assert_eq!(panes[0].group, "billing");
        assert_eq!(panes[0].pane_id, "%1");
        assert_eq!(panes[1].group, "");
    }

    fn fixture_procs() -> Vec<ClaudeProc> {
        parse_agents_json(include_str!("../../tests/fixtures/agents.json")).unwrap()
    }

    fn fixture_panes() -> Vec<Pane> {
        parse_list_panes(include_str!("../../tests/fixtures/list-panes.txt"))
    }

    #[test]
    fn a_process_finds_the_pane_it_runs_under() {
        let panes = "100 %1\n200 %2\n";
        let anc = |a: u32, p: u32| (a, p) == (200, 250);
        assert_eq!(pane_holding(panes, 250, anc).as_deref(), Some("%2"));
        assert_eq!(pane_holding(panes, 100, anc).as_deref(), Some("%1"));
        assert_eq!(pane_holding(panes, 300, anc), None);
    }

    #[test]
    fn a_background_session_shown_in_a_pane_joins_it() {
        // The pane's claude (5) is not listed: the session moved into a
        // background process (7) under it. A background run that a listed
        // session started (9 under 279801) stays out.
        let mut procs = fixture_procs();
        for (pid, under) in [(7, "x"), (9, "y")] {
            procs.push(ClaudeProc {
                pid,
                session_id: under.into(),
                status: AgentStatus::Idle,
            });
        }
        let anc = |a: u32, p: u32| {
            matches!(
                (a, p),
                (2466920, 279801) | (2466920, 9) | (279801, 9) | (3935219, 7)
            )
        };
        let agents = join(&fixture_panes(), &procs, anc);
        let ids: Vec<_> = agents.iter().map(|a| a.id.pid).collect();
        assert_eq!(ids, vec![279801, 7]);
        assert_eq!(agents[1].id.pane, "%48");
    }

    #[test]
    fn join_matches_pane_whose_pid_is_ancestor() {
        // chezmoi claude 279801 sits under pane %54 (pid 2466920); locus 280112 under %48 (3935219).
        let anc = |a: u32, p: u32| (a, p) == (2466920, 279801) || (a, p) == (3935219, 280112);
        let agents = join(&fixture_panes(), &fixture_procs(), anc);
        assert_eq!(agents.len(), 2);
        assert_eq!(
            agents[0].id,
            AgentId {
                pane: "%54".into(),
                pid: 279801
            }
        );
        assert_eq!(agents[0].window_index, 6);
        assert_eq!(agents[0].status, AgentStatus::Busy);
        assert!(!agents[0].waiting);
        assert_eq!(
            agents[1].id,
            AgentId {
                pane: "%48".into(),
                pid: 280112
            }
        );
        assert!(agents[1].waiting);
    }

    #[test]
    fn recorded_sessions_are_listed_in_the_panes_their_agents_still_run_in() {
        let panes = parse_list_panes(
            "main|1|api||%1|10|node|/w/api|\nmain|2|web||%2|20|node|/w/web|\nmain|3|sh||%3|30|zsh|/w|\n",
        );
        let record = |pane: &str, pid: u32, state: State| Record {
            agent: AgentKind::Codex,
            session_id: format!("s{pid}"),
            transcript: None,
            cwd: "/w".into(),
            pid,
            pane: pane.into(),
            state,
        };
        let records = vec![
            record("%1", 11, State::Idle),
            record("%2", 21, State::Busy),
            // Its agent has gone: forgotten.
            record("%3", 31, State::Idle),
            // Alive, but not under its pane any more: the pid is another's now.
            record("%2", 99, State::Idle),
            // Another tmux server's pane: left alone.
            record("%9", 11, State::Idle),
        ];
        let mut forgotten = Vec::new();
        let agents = recorded(
            &panes,
            records,
            |pid| pid != 31,
            |pane_pid, pid| pid == pane_pid + 1,
            |pane| forgotten.push(pane.to_string()),
        );
        assert_eq!(forgotten, ["%3"]);
        assert_eq!(agents.len(), 2);
        let api = &agents[0];
        assert_eq!((api.id.pane.as_str(), api.id.pid), ("%1", 11));
        assert_eq!(
            (api.kind, api.session_id.as_str()),
            (AgentKind::Codex, "s11")
        );
        // A turn that ended waits for you; one in a turn does not.
        assert!(api.waiting && api.status == AgentStatus::Idle);
        assert!(!agents[1].waiting && agents[1].status == AgentStatus::Busy);
    }

    #[test]
    fn join_matches_when_pane_pid_equals_claude_pid() {
        let mut procs = fixture_procs();
        procs[0].pid = 847984; // pane %56
        let agents = join(&fixture_panes(), &procs[..1], |_, _| false);
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].id.pane, "%56");
    }

    fn box_holding(text: &str) -> String {
        format!("● Done.\n─────\n\x1b[39m❯\u{a0}{text}\n─────\n  ctx:5%\n")
    }

    /// Screens to read in turn (the last repeats), and how many Enters were
    /// pressed.
    fn confirm_with(screens: &[String]) -> (Result<()>, usize) {
        let read = std::cell::Cell::new(0);
        let pressed = std::cell::Cell::new(0);
        let result = confirm_sent(
            AgentKind::Claude,
            || {
                let i = read.get().min(screens.len() - 1);
                read.set(read.get() + 1);
                Ok(screens[i].clone())
            },
            || {
                pressed.set(pressed.get() + 1);
                Ok(())
            },
            "merge them in order",
            Duration::from_millis(1),
        );
        (result, pressed.get())
    }

    #[test]
    fn a_message_left_in_the_input_box_gets_enter_again() {
        // Stuck through every check, then gone after the second Enter.
        let stuck_then_sent = |text: &str| {
            let mut screens = vec![box_holding(text); SENT_CHECKS as usize];
            screens.push(box_holding(""));
            screens
        };
        let (result, pressed) = confirm_with(&stuck_then_sent("merge them in order"));
        assert!(result.is_ok());
        assert_eq!(pressed, 1);
        // Sent at once: nothing more is pressed.
        let (result, pressed) = confirm_with(&[box_holding("")]);
        assert!(result.is_ok() && pressed == 0);
        // A long message shows as a placeholder.
        let pasted = stuck_then_sent("[Pasted text #1 +12 lines]");
        assert_eq!(confirm_with(&pasted).1, 1);
        // A box that clears a moment late needs nothing more.
        let late = [box_holding("merge them in order"), box_holding("")];
        assert_eq!(confirm_with(&late).1, 0);
        // Your own words in the box are not taken for the message.
        assert_eq!(confirm_with(&[box_holding("something else")]).1, 0);
    }

    #[test]
    fn a_message_that_stays_in_the_box_is_reported() {
        let (result, pressed) = confirm_with(&[box_holding("merge them in order")]);
        assert_eq!(pressed, 1, "Enter is pressed again once only");
        let e = result.unwrap_err().to_string();
        assert!(e.contains("still in its input box"), "{e}");
    }

    #[test]
    fn a_claude_started_by_another_claude_is_not_a_session_of_its_own() {
        // A hook of the session at 279801 runs claude -p as 990001.
        let mut procs = fixture_procs();
        let mut child = procs[0].clone();
        child.pid = 990001;
        child.session_id = "headless".into();
        procs.push(child);
        let anc = |a: u32, p: u32| {
            matches!(
                (a, p),
                (2466920 | 279801, 990001) | (2466920, 279801) | (3935219, 280112)
            )
        };
        let agents = join(&fixture_panes(), &procs, anc);
        let pids: Vec<u32> = agents.iter().map(|a| a.id.pid).collect();
        assert_eq!(pids, [279801, 280112]);
    }

    #[test]
    fn join_drops_process_without_pane() {
        assert!(join(&fixture_panes(), &fixture_procs(), |_, _| false).is_empty());
    }

    #[test]
    fn claude_agents_runs_again_only_when_panes_change_or_after_ten_seconds() {
        let panes = fixture_panes();
        let keys = pane_keys(&panes);
        let t = Instant::now();
        let seen = ProcsSeen {
            panes: keys.clone(),
            at: t,
            procs: Vec::new(),
        };
        assert!(!procs_fresh(None, &keys, t));
        assert!(procs_fresh(Some(&seen), &keys, t + Duration::from_secs(9)));
        assert!(!procs_fresh(Some(&seen), &keys, t + PROCS_EVERY));
        let mut waiting = panes.clone();
        waiting[0].waiting = !waiting[0].waiting;
        assert!(!procs_fresh(Some(&seen), &pane_keys(&waiting), t));
        let mut fewer = panes.clone();
        fewer.pop();
        assert!(!procs_fresh(Some(&seen), &pane_keys(&fewer), t));
        let mut started = panes;
        started[7].command = "claude".into();
        assert!(!procs_fresh(Some(&seen), &pane_keys(&started), t));
    }

    #[test]
    fn malformed_lines_are_skipped() {
        assert!(parse_list_panes("garbage\n\nmain|x|w|%1|1|c|/|\n").is_empty());
    }

    /// A copy made by a client inside a popup reaches the outer client's
    /// terminal only once it is forwarded.
    ///
    /// Linux only: the outer client runs under util-linux's `script`. The
    /// BSD `script` on macOS attaches no client on a CI runner, and the
    /// forwarding is tmux's own, the same on both.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_in_a_popup_is_forwarded_to_the_outer_clipboard() {
        let dir = tempfile::tempdir().unwrap();
        let socket = format!("aq-clip-{}", std::process::id());
        let server = ["-L", socket.as_str(), "-f", "/dev/null"];
        let tmux = |args: &[&str]| {
            Command::new("tmux")
                .env_remove("TMUX")
                .args(server)
                .args(args)
                .output()
                .unwrap()
        };
        tmux(&["new-session", "-d", "-s", "outer", "-x", "100", "-y", "30"]);
        tmux(&["set", "-g", "set-clipboard", "on"]);
        tmux(&["new-session", "-d", "-s", "inner"]);
        let log = dir.path().join("outer.log");
        let attach = format!("tmux -L {socket} -f /dev/null attach -t outer");
        let mut outer = Command::new("script");
        outer.env_remove("TMUX").env("TERM", "xterm-256color");
        outer.args(["-qfc", &attach]).arg(&log);
        let mut outer = outer.stdout(std::process::Stdio::null()).spawn().unwrap();
        let clients = |session: &str| {
            let out = tmux(&["list-clients", "-F", "#{client_name} #{session_name}"]);
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.strip_suffix(&format!(" {session}")).map(str::to_string))
        };
        let wait = |session: &str| {
            for _ in 0..50 {
                if let Some(c) = clients(session) {
                    return c;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            panic!("no client on {session}");
        };
        let client = wait("outer");
        let inner = format!("TMUX= tmux -L {socket} -f /dev/null attach -t inner");
        let popup = std::thread::spawn({
            let socket = socket.clone();
            let client = client.clone();
            move || {
                Command::new("tmux")
                    .env_remove("TMUX")
                    .args(["-L", &socket, "-f", "/dev/null"])
                    .args(["display-popup", "-c", &client, "-E", &inner])
                    .output()
            }
        });
        let inner_client = wait("inner");
        let open = std::sync::atomic::AtomicBool::new(true);
        let marker = "PASTEME-4321";
        std::thread::scope(|s| {
            s.spawn(|| super::forward_copies(&open, &client, &server));
            std::thread::sleep(Duration::from_millis(400));
            // As a mouse selection in the popup's shell copies.
            tmux(&["set-buffer", "-w", "-t", &inner_client, marker]);
            std::thread::sleep(Duration::from_millis(800));
            open.store(false, std::sync::atomic::Ordering::Relaxed);
        });
        tmux(&["kill-server"]);
        let _ = popup.join();
        let _ = outer.wait();
        // The marker in base64, as OSC 52 carries it.
        let sent = "UEFTVEVNRS00MzIx";
        let seen = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
        assert!(
            seen.contains(sent),
            "the copy never reached the outer terminal"
        );
    }
}
