//! `aq hook <event>`: a Claude Code hook that forwards the event to the
//! running `aq` and prints its decision. Blocking std I/O only.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::agents::codex;
use crate::agents::registry::{self, Record, State};
use crate::config::current_uid;
use crate::flag::candidate::{candidates, is_flag_tool};
use crate::ipc::{HookReply, HookRequest};
use crate::model::AgentKind;

/// What a step-mode edit with no answer tells the agent.
pub const WAITING_REASON: &str = "Waiting for human review in aq. Try this edit again shortly.";

/// What a flagged action with no answer tells the agent.
pub const FLAG_WAITING_REASON: &str = "Held in aq: this action needs the developer's answer there. Do not try another way to do the same thing; tell them it is waiting in aq.";

/// Seconds the hook waits by default; the hook command's `timeout` is 3600.
pub const DEFAULT_DEADLINE_SECS: u64 = 3570;

/// The most a PostToolUse hook spends handing its report to aq.
const POST_TOOL_WAIT: Duration = Duration::from_secs(2);

/// Set for the model calls aq itself starts, so their hooks neither wait on
/// aq nor list the call as a session.
pub const NO_HOOKS_ENV: &str = "AQ_NO_HOOKS";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum HookEvent {
    PreTool,
    PostTool,
    Permission,
    /// A session started.
    Start,
    /// A turn started.
    Prompt,
    /// A turn ended.
    Stop,
    /// The session ended.
    End,
}

impl HookEvent {
    /// What the event says its session is doing now; `None` for a tool's
    /// event, and `Some(None)` when the session is over.
    fn session_state(self) -> Option<Option<State>> {
        match self {
            HookEvent::Start => Some(Some(State::New)),
            HookEvent::Prompt => Some(Some(State::Busy)),
            HookEvent::Stop => Some(Some(State::Idle)),
            HookEvent::End => Some(None),
            HookEvent::PreTool | HookEvent::PostTool | HookEvent::Permission => None,
        }
    }
}

/// Runs the hook against the configured socket, with `$TMUX_PANE` as the pane.
pub fn run_hook(
    agent: AgentKind,
    event: HookEvent,
    stdin: impl Read,
    deadline: Duration,
) -> Result<Option<String>> {
    if std::env::var_os(NO_HOOKS_ENV).is_some() {
        return Ok(quiet(agent, event));
    }
    let socket = crate::config::paths().socket;
    run_agent_hook_with(&socket, tmux_pane, agent, event, stdin, deadline)
}

/// The tmux pane this runs in, if any: `$TMUX_PANE`, or else the pane
/// found from the process's parents.
pub fn tmux_pane() -> Option<String> {
    std::env::var("TMUX_PANE")
        .ok()
        .filter(|p| !p.is_empty())
        .or_else(|| crate::agents::tmux::pane_of_process(std::process::id()))
}

/// How long `aq tell` waits for aq.
const TELL_WAIT: Duration = Duration::from_secs(5);

/// `aq tell`: sends `req` to aq at `socket`, and returns whether it
/// worked and what to print.
pub fn tell(socket: &Path, req: &HookRequest) -> (bool, String) {
    let unanswered = || (false, "aq did not answer, so nothing was sent".to_string());
    match connect(socket, TELL_WAIT) {
        Connect::NoAq => (false, "aq is not running, so nothing was sent".to_string()),
        Connect::TimedOut => unanswered(),
        Connect::Connected(stream) => match exchange(stream, req, Instant::now() + TELL_WAIT) {
            Some(HookReply::Note { ok, text }) => (ok, text),
            _ => unanswered(),
        },
    }
}

/// Returns the JSON to print on stdout, or `None` to print nothing. `pane`
/// is called only once the call is known to go to aq, so an ordinary Bash
/// call never looks for its tmux pane.
pub fn run_hook_with(
    socket: &Path,
    pane: impl FnOnce() -> Option<String>,
    event: HookEvent,
    stdin: impl Read,
    deadline: Duration,
) -> Result<Option<String>> {
    run_agent_hook_with(socket, pane, AgentKind::Claude, event, stdin, deadline)
}

/// `run_hook_with` for a hook of `agent`, whose input and answer have that
/// agent's own form.
pub fn run_agent_hook_with(
    socket: &Path,
    pane: impl FnOnce() -> Option<String>,
    agent: AgentKind,
    event: HookEvent,
    mut stdin: impl Read,
    deadline: Duration,
) -> Result<Option<String>> {
    let mut input = String::new();
    stdin
        .read_to_string(&mut input)
        .context("reading hook input")?;
    let input: Value = serde_json::from_str(&input).context("parsing hook input")?;
    let input = match agent {
        AgentKind::Antigravity => crate::agents::antigravity::hook_input(&input),
        AgentKind::Pi => crate::agents::pi::hook_input(&input),
        AgentKind::Claude | AgentKind::Codex => input,
    };
    if let Some(state) = event.session_state() {
        if !agent.lists_own_sessions()
            && let Some(pane) = pane()
        {
            let dir = registry::dir_beside(socket);
            note_session(&dir, agent, &input, pane, state);
        }
        return Ok(quiet(agent, event));
    }
    let tool_name = input["tool_name"].as_str().unwrap_or_default();
    let flag_tool = event == HookEvent::PreTool && is_flag_tool(tool_name);
    if flag_tool {
        match is_candidate(|| !candidates(tool_name, &input["tool_input"]).is_empty()) {
            // Ordinary commands are the common case: leave without contacting aq.
            Some(false) => return Ok(quiet(agent, event)),
            Some(true) => {}
            // The check itself failed: silence must not let the call through.
            None => return Ok(output(agent, event, true, None)),
        }
    }
    let pane = pane();
    let requests: Vec<HookRequest> = tool_calls(agent, event, &input)
        .into_iter()
        .map(|(name, tool_input)| request(event, &input, &name, tool_input, pane.clone()))
        .collect();

    if event == HookEvent::PostTool {
        // The tool already ran: report it and go, so nothing waits on aq.
        for req in &requests {
            send_only(socket, req);
        }
        return Ok(quiet(agent, event));
    }
    let end = Instant::now() + deadline;
    let mut last = Some(HookReply::NoDecision);
    for req in &requests {
        let wait = end.saturating_duration_since(Instant::now());
        last = match connect(socket, wait) {
            // No aq of ours listening: the agent behaves as if there were no hook.
            Connect::NoAq => return Ok(quiet(agent, event)),
            Connect::TimedOut => None,
            Connect::Connected(stream) => exchange(stream, req, end),
        };
        // One refused or unanswered file of a patch stops all of it.
        if !matches!(last, Some(HookReply::Allow | HookReply::NoDecision)) {
            break;
        }
    }
    // An option menu with no answer shows in the window as usual.
    if last.is_none() && input["tool_name"] == crate::choice::TOOL {
        return Ok(quiet(agent, event));
    }
    Ok(output(agent, event, flag_tool, last))
}

/// The tool calls a hook's input stands for, each as the tool's name and
/// its input. Codex changes several files with one patch; aq shows a file
/// at a time, as it does Claude's edits.
fn tool_calls(agent: AgentKind, event: HookEvent, input: &Value) -> Vec<(String, Value)> {
    let tool_name = input["tool_name"].as_str().unwrap_or_default();
    let tool_input = input.get("tool_input").cloned().unwrap_or(Value::Null);
    let patch = tool_input["command"].as_str();
    if agent == AgentKind::Codex
        && tool_name == codex::PATCH_TOOL
        && event != HookEvent::Permission
        && let Some(patch) = patch
    {
        let cwd = Path::new(input["cwd"].as_str().unwrap_or("/"));
        let applied = event == HookEvent::PostTool;
        return codex::patch_edits(patch, cwd, applied, |file| {
            std::fs::read_to_string(file).ok()
        })
        .into_iter()
        .map(|(name, input)| (name.to_string(), input))
        .collect();
    }
    vec![(tool_name.to_string(), tool_input)]
}

/// Saves what a session's own event says of it, or forgets the session
/// when it is over (`state` is `None`).
fn note_session(dir: &Path, agent: AgentKind, input: &Value, pane: String, state: Option<State>) {
    let Some(state) = state else {
        registry::forget(dir, &pane);
        return;
    };
    let old = registry::load(dir, &pane).filter(|r| r.agent == agent);
    let given = |key: &str| input[key].as_str().filter(|s| !s.is_empty());
    let record = Record {
        agent,
        session_id: given("session_id")
            .map(str::to_string)
            .or_else(|| old.as_ref().map(|r| r.session_id.clone()))
            .unwrap_or_default(),
        transcript: given("transcript_path")
            .map(Into::into)
            .or_else(|| old.as_ref().and_then(|r| r.transcript.clone())),
        cwd: given("cwd")
            .map(Into::into)
            .or_else(|| old.as_ref().map(|r| r.cwd.clone()))
            .unwrap_or_default(),
        pid: crate::agents::procs::agent_above(std::process::id(), agent.program()),
        pane,
        state,
    };
    // A session aq cannot list is only not shown: the agent goes on.
    let _ = registry::save(dir, &record);
}

/// What a hook prints when aq has nothing to say. Codex wants JSON from a
/// Stop hook, and Antigravity a decision from every PreToolUse hook: `allow`
/// there leaves the call to its own rules, as silence does elsewhere.
fn quiet(agent: AgentKind, event: HookEvent) -> Option<String> {
    match (agent, event) {
        (AgentKind::Claude | AgentKind::Pi, _) => None,
        (AgentKind::Codex, HookEvent::Stop) => Some("{}".into()),
        (AgentKind::Codex, _) => None,
        (AgentKind::Antigravity, HookEvent::PreTool) => {
            Some(json!({"decision": "allow"}).to_string())
        }
        (AgentKind::Antigravity, _) => Some("{}".into()),
    }
}

/// Runs the candidate check, or `None` if it panicked.
fn is_candidate(check: impl FnOnce() -> bool) -> Option<bool> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(check)).ok()
}

enum Connect {
    NoAq,
    /// Our aq's socket exists but did not take the connection in time.
    TimedOut,
    Connected(UnixStream),
}

/// Connects to our own user's aq, waiting at most `wait`. The socket's
/// directory must be private, and the listener must run as this user.
fn connect(socket: &Path, wait: Duration) -> Connect {
    let private = socket
        .parent()
        .is_some_and(|dir| crate::ipc::check_private_dir(dir).is_ok());
    if !private {
        return Connect::NoAq;
    }
    // A blocking connect to a stuck aq can hang, so it runs on a thread that
    // is left behind if it does not finish in time.
    let (tx, rx) = mpsc::channel();
    let path = socket.to_path_buf();
    std::thread::spawn(move || {
        let _ = tx.send(UnixStream::connect(path));
    });
    match rx.recv_timeout(wait) {
        Ok(Ok(stream)) if crate::ipc::peer_uid(&stream).ok() == Some(current_uid()) => {
            Connect::Connected(stream)
        }
        Ok(_) => Connect::NoAq,
        Err(_) => Connect::TimedOut,
    }
}

/// Asks aq at `socket` for its notices, waiting until their ids are not
/// `have`. `None` when aq is not running or stopped meanwhile.
pub fn notices(socket: &Path, have: Vec<String>) -> Option<Vec<crate::notify::Notice>> {
    let Connect::Connected(stream) = connect(socket, TELL_WAIT) else {
        return None;
    };
    // The wait is as long as nothing changes.
    let end = Instant::now() + Duration::from_secs(365 * 24 * 60 * 60);
    match exchange(stream, &HookRequest::Notices { have }, end)? {
        HookReply::Notices { list } => Some(list),
        _ => None,
    }
}

/// Sends the request and waits for one reply line until `end`. `None` means
/// no answer: the deadline passed, the connection closed, or the reply was
/// unreadable.
fn exchange(mut stream: UnixStream, req: &HookRequest, end: Instant) -> Option<HookReply> {
    // A zero timeout is an error for the socket, so wait at least 1 ms.
    let left = || {
        end.saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1))
    };
    stream.set_write_timeout(Some(left())).ok()?;
    let mut line = serde_json::to_string(req).ok()?;
    line.push('\n');
    stream.write_all(line.as_bytes()).ok()?;
    stream.set_read_timeout(Some(left())).ok()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).ok()?;
    serde_json::from_str(&reply).ok()
}

/// Sends the request and does not wait for a reply. Failures are ignored: a
/// missed report only means a missed card.
fn send_only(socket: &Path, req: &HookRequest) {
    let end = Instant::now() + POST_TOOL_WAIT;
    if let Connect::Connected(mut stream) = connect(socket, POST_TOOL_WAIT)
        && let Ok(mut line) = serde_json::to_string(req)
    {
        line.push('\n');
        let left = end.saturating_duration_since(Instant::now());
        let _ = stream.set_write_timeout(Some(left.max(Duration::from_millis(1))));
        let _ = stream.write_all(line.as_bytes());
    }
}

/// What aq is asked about one call of `tool_name` with `tool_input`; the
/// rest comes from the hook's `input`.
fn request(
    event: HookEvent,
    input: &Value,
    tool_name: &str,
    tool_input: Value,
    pane: Option<String>,
) -> HookRequest {
    let s = |key: &str| input[key].as_str().unwrap_or_default().to_string();
    let tool_name = tool_name.to_string();
    match event {
        HookEvent::PostTool => HookRequest::PostTool {
            session_id: s("session_id"),
            cwd: s("cwd"),
            tool_name,
            tool_input,
        },
        HookEvent::Permission => HookRequest::Permission {
            session_id: s("session_id"),
            cwd: s("cwd"),
            tool_name,
            tool_input,
            pane,
        },
        // A session's own events are dealt with before any request is made.
        _ => HookRequest::PreTool {
            session_id: s("session_id"),
            transcript_path: s("transcript_path"),
            cwd: s("cwd"),
            tool_name,
            tool_use_id: s("tool_use_id"),
            tool_input,
            pane,
        },
    }
}

/// The hook's stdout for a reply (`None` when no reply came), as `agent`
/// reads it.
fn output(
    agent: AgentKind,
    event: HookEvent,
    flag_tool: bool,
    reply: Option<HookReply>,
) -> Option<String> {
    let waiting = if flag_tool {
        FLAG_WAITING_REASON
    } else {
        WAITING_REASON
    };
    match (agent, event, &reply) {
        (AgentKind::Claude, ..) => {}
        // Codex reads Claude Code's answers, but an `allow` of its own kind
        // must come with a changed input: saying nothing lets the call run.
        (
            AgentKind::Codex,
            HookEvent::PreTool,
            Some(HookReply::Allow | HookReply::Answer { .. }),
        ) => {
            return None;
        }
        (AgentKind::Codex, ..) => {}
        (AgentKind::Antigravity, HookEvent::PreTool, Some(HookReply::Deny { reason })) => {
            return Some(json!({"decision": "deny", "reason": reason}).to_string());
        }
        // An edit or a flagged action with no answer is refused, never let through.
        (AgentKind::Antigravity, HookEvent::PreTool, None) => {
            return Some(json!({"decision": "deny", "reason": waiting}).to_string());
        }
        (AgentKind::Antigravity, ..) => return quiet(agent, event),
        // aq's own extension reads this: a call is held only by `block`.
        (AgentKind::Pi, HookEvent::PreTool, Some(HookReply::Deny { reason })) => {
            return Some(json!({"block": true, "reason": reason}).to_string());
        }
        (AgentKind::Pi, HookEvent::PreTool, None) => {
            return Some(json!({"block": true, "reason": waiting}).to_string());
        }
        (AgentKind::Pi, ..) => return quiet(agent, event),
    }
    let specific = match (event, reply) {
        (HookEvent::Start | HookEvent::Prompt | HookEvent::Stop | HookEvent::End, _) => {
            return quiet(agent, event);
        }
        (HookEvent::PreTool, Some(HookReply::Allow)) => json!({
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
        }),
        (HookEvent::PreTool, Some(HookReply::Answer { input })) => json!({
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "updatedInput": input,
        }),
        // Only a PreToolUse hook is ever given an answer.
        (HookEvent::Permission, Some(HookReply::Answer { .. })) => return None,
        (HookEvent::PreTool, Some(HookReply::Deny { reason })) => pre_tool_deny(&reason),
        (HookEvent::PreTool, Some(HookReply::NoDecision)) => return None,
        // A flagged action with no answer is refused, never let through.
        (HookEvent::PreTool, None) if flag_tool => pre_tool_deny(FLAG_WAITING_REASON),
        // Step-mode edits with no answer are refused, never let through.
        (HookEvent::PreTool, None) => pre_tool_deny(WAITING_REASON),
        (HookEvent::Permission, Some(HookReply::Allow)) => json!({
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "allow"},
        }),
        (HookEvent::Permission, Some(HookReply::Deny { reason })) => json!({
            "hookEventName": "PermissionRequest",
            "decision": {"behavior": "deny", "message": reason},
        }),
        // No answer leaves the normal prompt waiting in the window.
        (HookEvent::Permission, Some(HookReply::NoDecision) | None) => return None,
        // Shell-change cards come after the fact; the hook only reports.
        (HookEvent::PostTool, _) => return None,
        // Only `aq tell` is answered with a note.
        (_, Some(HookReply::Note { .. } | HookReply::Notices { .. })) => return None,
    };
    Some(json!({ "hookSpecificOutput": specific }).to_string())
}

fn pre_tool_deny(reason: &str) -> Value {
    json!({
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": reason,
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    use super::*;

    fn bash(command: &str) -> String {
        json!({
            "session_id": "s1",
            "tool_name": "Bash",
            "tool_input": {"command": command},
        })
        .to_string()
    }

    fn private_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    fn run(socket: &Path, input: &str) -> Option<String> {
        run_hook_with(
            socket,
            || None,
            HookEvent::PreTool,
            input.as_bytes(),
            Duration::from_secs(5),
        )
        .unwrap()
    }

    /// A socket that accepts one connection and closes it without replying.
    fn closing_listener(dir: &Path) -> std::path::PathBuf {
        let socket = dir.join("aq.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        std::thread::spawn(move || {
            let _ = listener.accept();
        });
        socket
    }

    #[test]
    fn ordinary_bash_never_connects() {
        let missing = Path::new("/nonexistent-aq-dir/aq.sock");
        assert_eq!(run(missing, &bash("ls")), None);

        // A listener that never accepts would stall a connect; ordinary
        // commands must not even try.
        let dir = private_dir();
        let socket = dir.path().join("aq.sock");
        let _listener = UnixListener::bind(&socket).unwrap();
        let start = Instant::now();
        assert_eq!(run(&socket, &bash("ls -la && echo hi")), None);
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_candidate_with_no_answer_is_denied_with_the_flag_reason() {
        let dir = private_dir();
        let socket = closing_listener(dir.path());
        let out = run(&socket, &bash("git push origin main")).expect("a deny");
        let v: Value = serde_json::from_str(&out).unwrap();
        let specific = &v["hookSpecificOutput"];
        assert_eq!(specific["hookEventName"], "PreToolUse");
        assert_eq!(specific["permissionDecision"], "deny");
        assert_eq!(specific["permissionDecisionReason"], FLAG_WAITING_REASON);
    }

    #[test]
    fn the_pane_is_looked_up_only_for_a_call_that_goes_to_aq() {
        let missing = Path::new("/nonexistent-aq-dir/aq.sock");
        let looked = std::cell::Cell::new(false);
        let pane = || {
            looked.set(true);
            None
        };
        let out = run_hook_with(
            missing,
            pane,
            HookEvent::PreTool,
            bash("ls").as_bytes(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(out, None);
        assert!(!looked.get());
        let pane = || {
            looked.set(true);
            None
        };
        run_hook_with(
            missing,
            pane,
            HookEvent::PreTool,
            bash("git push").as_bytes(),
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(looked.get());
    }

    #[test]
    fn a_check_that_panics_reads_as_no_answer_and_is_denied() {
        assert_eq!(is_candidate(|| true), Some(true));
        assert_eq!(is_candidate(|| false), Some(false));
        assert_eq!(is_candidate(|| panic!("bad parse")), None);
        let v: Value = serde_json::from_str(
            &output(AgentKind::Claude, HookEvent::PreTool, true, None).unwrap(),
        )
        .unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            v["hookSpecificOutput"]["permissionDecisionReason"],
            FLAG_WAITING_REASON
        );
    }

    #[test]
    fn a_candidate_with_no_aq_prints_nothing() {
        let missing = Path::new("/nonexistent-aq-dir/aq.sock");
        assert_eq!(run(missing, &bash("git push")), None);
    }

    #[test]
    fn an_edit_with_no_answer_keeps_its_old_reason() {
        let dir = private_dir();
        let socket = closing_listener(dir.path());
        let input = json!({
            "session_id": "s1",
            "tool_name": "Write",
            "tool_input": {"file_path": "/w/x", "content": "hi"},
        })
        .to_string();
        let out = run(&socket, &input).expect("a deny");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            v["hookSpecificOutput"]["permissionDecisionReason"],
            WAITING_REASON
        );
    }

    /// A socket that answers each connection in turn with the next of
    /// `replies`, and hands back the requests it was sent.
    fn answering(
        dir: &Path,
        replies: Vec<HookReply>,
    ) -> (std::path::PathBuf, mpsc::Receiver<HookRequest>) {
        let socket = dir.join("aq.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for reply in replies {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut line = String::new();
                let mut reader = BufReader::new(stream);
                reader.read_line(&mut line).unwrap();
                let _ = tx.send(serde_json::from_str(&line).unwrap());
                let mut out = serde_json::to_string(&reply).unwrap();
                out.push('\n');
                let _ = reader.get_mut().write_all(out.as_bytes());
            }
        });
        (socket, rx)
    }

    fn run_as(socket: &Path, agent: AgentKind, event: HookEvent, input: &Value) -> Option<String> {
        run_agent_hook_with(
            socket,
            || Some("%7".into()),
            agent,
            event,
            input.to_string().as_bytes(),
            Duration::from_secs(5),
        )
        .unwrap()
    }

    fn patch(dir: &Path) -> Value {
        std::fs::write(dir.join("a.txt"), "hello\nworld\n").unwrap();
        json!({
            "session_id": "s1",
            "cwd": dir,
            "tool_name": "apply_patch",
            "tool_input": {"command": "*** Begin Patch\n*** Update File: a.txt\n@@\n-hello\n+HELLO\n*** Add File: b.txt\n+one\n*** End Patch"},
        })
    }

    #[test]
    fn a_codex_patch_is_asked_about_a_file_at_a_time() {
        let dir = private_dir();
        let (socket, asked) = answering(dir.path(), vec![HookReply::Allow, HookReply::Allow]);
        let out = run_as(
            &socket,
            AgentKind::Codex,
            HookEvent::PreTool,
            &patch(dir.path()),
        );
        // Codex runs a call its hook says nothing about.
        assert_eq!(out, None);
        let asked: Vec<HookRequest> = asked.try_iter().collect();
        let edits: Vec<(String, Value)> = asked
            .into_iter()
            .map(|r| match r {
                HookRequest::PreTool {
                    tool_name,
                    tool_input,
                    ..
                } => (tool_name, tool_input),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[0].0, "Write");
        assert_eq!(edits[0].1["content"], "HELLO\nworld\n");
        assert_eq!(edits[0].1["file_path"], json!(dir.path().join("a.txt")));
        assert_eq!(edits[1].1["content"], "one\n");
    }

    #[test]
    fn one_refused_file_refuses_the_whole_codex_patch() {
        let dir = private_dir();
        let deny = HookReply::Deny {
            reason: "not this".into(),
        };
        let (socket, asked) = answering(dir.path(), vec![deny, HookReply::Allow]);
        let out = run_as(
            &socket,
            AgentKind::Codex,
            HookEvent::PreTool,
            &patch(dir.path()),
        )
        .expect("a deny");
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(
            v["hookSpecificOutput"]["permissionDecisionReason"],
            "not this"
        );
        assert_eq!(asked.try_iter().count(), 1, "the second file is not asked");
    }

    #[test]
    fn a_sessions_own_events_keep_its_record() {
        let dir = private_dir();
        let socket = dir.path().join("aq.sock");
        let sessions = registry::dir_beside(&socket);
        let input = json!({
            "session_id": "s1",
            "transcript_path": "/h/.codex/sessions/2026/11/30/rollout-x-s1.jsonl",
            "cwd": "/w",
        });
        // No aq is listening: the record is kept all the same.
        let run = |event| run_as(&socket, AgentKind::Codex, event, &input);
        assert_eq!(run(HookEvent::Start), None);
        let record = registry::load(&sessions, "%7").unwrap();
        assert_eq!((record.agent, record.state), (AgentKind::Codex, State::New));
        assert_eq!(record.session_id, "s1");
        assert_eq!(run(HookEvent::Prompt), None);
        assert_eq!(registry::load(&sessions, "%7").unwrap().state, State::Busy);
        // Codex wants JSON from a Stop hook.
        assert_eq!(run(HookEvent::Stop), Some("{}".into()));
        // An event that names no transcript keeps the one known.
        let bare = json!({"session_id": "s1"});
        run_as(&socket, AgentKind::Codex, HookEvent::Stop, &bare);
        let record = registry::load(&sessions, "%7").unwrap();
        assert_eq!(record.state, State::Idle);
        assert!(record.transcript.is_some() && record.cwd == Path::new("/w"));
        run(HookEvent::End);
        assert_eq!(registry::load(&sessions, "%7"), None);
        // Claude Code lists its own sessions: nothing is recorded for it.
        run_as(&socket, AgentKind::Claude, HookEvent::Start, &input);
        assert_eq!(registry::all(&sessions), []);
    }

    #[test]
    fn antigravity_is_answered_in_its_own_words() {
        let dir = private_dir();
        let call = |command: &str| {
            json!({
                "conversationId": "c1",
                "workspacePaths": ["/w"],
                "toolCall": {"name": "run_command", "args": {"CommandLine": command}},
            })
        };
        let run = |socket: &Path, event, command: &str| {
            let out = run_as(socket, AgentKind::Antigravity, event, &call(command)).unwrap();
            serde_json::from_str::<Value>(&out).unwrap()
        };
        // Every PreToolUse hook must decide: `allow` leaves it to its rules.
        let missing = Path::new("/nonexistent-aq-dir/aq.sock");
        assert_eq!(
            run(missing, HookEvent::PreTool, "ls"),
            json!({"decision": "allow"})
        );
        assert_eq!(
            run(missing, HookEvent::PreTool, "git push"),
            json!({"decision": "allow"})
        );
        assert_eq!(run(missing, HookEvent::PostTool, "ls"), json!({}));
        // A flagged command is held, and refused with the reason given.
        let deny = HookReply::Deny {
            reason: "not now".into(),
        };
        let (socket, asked) = answering(dir.path(), vec![deny]);
        assert_eq!(
            run(&socket, HookEvent::PreTool, "git push origin main"),
            json!({"decision": "deny", "reason": "not now"})
        );
        let HookRequest::PreTool {
            session_id,
            tool_name,
            tool_input,
            ..
        } = asked.recv().unwrap()
        else {
            panic!("a pre-tool request");
        };
        assert_eq!((session_id.as_str(), tool_name.as_str()), ("c1", "Bash"));
        assert_eq!(tool_input["command"], "git push origin main");
        // With no answer it is refused, never let through.
        let closing = private_dir();
        let socket = closing_listener(closing.path());
        let v = run(&socket, HookEvent::PreTool, "git push origin main");
        assert_eq!(v["decision"], "deny");
        assert_eq!(v["reason"], FLAG_WAITING_REASON);
    }
    #[test]
    fn pi_is_answered_in_the_words_of_aqs_extension() {
        let dir = private_dir();
        let call = |name: &str, input: Value| {
            json!({
                "sessionId": "p1",
                "sessionFile": "/h/.pi/agent/sessions/--w--/x_p1.jsonl",
                "cwd": "/w",
                "toolName": name,
                "toolCallId": "call_1",
                "input": input,
            })
        };
        let bash = |command: &str| call("bash", json!({"command": command}));
        // An ordinary command, or no aq, prints nothing: the call goes on.
        let missing = Path::new("/nonexistent-aq-dir/aq.sock");
        assert_eq!(
            run_as(missing, AgentKind::Pi, HookEvent::PreTool, &bash("ls")),
            None
        );
        assert_eq!(
            run_as(
                missing,
                AgentKind::Pi,
                HookEvent::PreTool,
                &bash("git push")
            ),
            None
        );
        // A flagged command is held, and blocked with the reason given.
        let deny = HookReply::Deny {
            reason: "not now".into(),
        };
        let (socket, asked) = answering(dir.path(), vec![deny, HookReply::Allow]);
        let out = run_as(
            &socket,
            AgentKind::Pi,
            HookEvent::PreTool,
            &bash("git push origin main"),
        );
        assert_eq!(
            serde_json::from_str::<Value>(&out.unwrap()).unwrap(),
            json!({"block": true, "reason": "not now"})
        );
        let HookRequest::PreTool {
            session_id,
            transcript_path,
            tool_name,
            ..
        } = asked.recv().unwrap()
        else {
            panic!("a pre-tool request");
        };
        assert_eq!((session_id.as_str(), tool_name.as_str()), ("p1", "Bash"));
        assert!(transcript_path.ends_with("x_p1.jsonl"));
        // An edit is asked about with its whole path, and let through.
        let edit = call(
            "edit",
            json!({"path": "a.rs", "edits": [{"oldText": "a", "newText": "b"}]}),
        );
        assert_eq!(
            run_as(&socket, AgentKind::Pi, HookEvent::PreTool, &edit),
            None
        );
        let HookRequest::PreTool { tool_input, .. } = asked.recv().unwrap() else {
            panic!("a pre-tool request");
        };
        assert_eq!(tool_input["file_path"], "/w/a.rs");
        // With no answer it is blocked, never let through.
        let closing = private_dir();
        let socket = closing_listener(closing.path());
        let out = run_as(
            &socket,
            AgentKind::Pi,
            HookEvent::PreTool,
            &bash("git push origin main"),
        );
        let v: Value = serde_json::from_str(&out.unwrap()).unwrap();
        assert_eq!(
            (&v["block"], &v["reason"]),
            (&json!(true), &json!(FLAG_WAITING_REASON))
        );
        // Its session's events are recorded like Codex's.
        let sessions = registry::dir_beside(&socket);
        run_as(
            &socket,
            AgentKind::Pi,
            HookEvent::Stop,
            &json!({"sessionId": "p1", "cwd": "/w", "sessionFile": "/f.jsonl"}),
        );
        let record = registry::load(&sessions, "%7").unwrap();
        assert_eq!((record.agent, record.state), (AgentKind::Pi, State::Idle));
        assert_eq!(record.transcript.as_deref(), Some(Path::new("/f.jsonl")));
    }
}
