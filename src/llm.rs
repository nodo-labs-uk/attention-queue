//! Background `claude -p` work: quiz questions, judging answers, side
//! questions and the summary on a permission card.

use std::collections::{BTreeSet, VecDeque};
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use crate::model::AgentKind;
use crate::transcript::Said;

pub const QUIZ_PROMPT: &str = include_str!("../prompts/quiz.md");
pub const JUDGE_PROMPT: &str = include_str!("../prompts/judge.md");
pub const GIST_PROMPT: &str = include_str!("../prompts/gist.md");
pub const PLAN_GIST_PROMPT: &str = include_str!("../prompts/plan-gist.md");
pub const FLAG_PROMPT: &str = include_str!("../prompts/flag.md");
pub const FLAG_QUESTION_PROMPT: &str = include_str!("../prompts/flag-question.md");
pub const PEER_PROMPT: &str = include_str!("../prompts/peer.md");
pub const QUIZ_SCHEMA: &str = include_str!("../schemas/quiz.json");
pub const JUDGE_SCHEMA: &str = include_str!("../schemas/judge.json");
pub const FLAG_SCHEMA: &str = include_str!("../schemas/flag.json");
pub const FLAG_QUESTION_SCHEMA: &str = include_str!("../schemas/flag-question.json");
pub const PEER_SCHEMA: &str = include_str!("../schemas/peer.json");
pub const ITEMS_SCHEMA: &str = include_str!("../schemas/items.json");

/// How long one `claude -p` call may take before it is killed.
pub const TIMEOUT: Duration = Duration::from_secs(180);

/// How long a flag job may take: the card waits for it.
pub const FLAG_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a peer review may take: it reads the code around a whole turn's
/// change, in the background.
pub const PEER_TIMEOUT: Duration = Duration::from_secs(900);

/// How long a project's check may take in peer mode.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(900);

/// What a job is for, so its result finds its way back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    /// Write the questions for the quiz card.
    Quiz,
    /// Review a session's change as `reviewer`, whichever agent answers
    /// aq's other questions.
    Peer { reviewer: AgentKind },
    /// Judge the free-text answer to question `question`.
    Judge { question: usize },
    /// `W` or `T`, number `index` of the ask overlay, on the small model.
    /// With a session it reads the session's last turns from its
    /// transcript, or forks it when there is no transcript to read.
    Ask {
        index: usize,
        session_id: Option<String>,
    },
    /// Say what the code picked on a review card does, and define what it
    /// calls, on the small model with the project's files to read: question
    /// `index` of ask window `window`.
    Explain { window: u64, index: usize },
    /// Say what a permission card's tool call does and what it is for, on the
    /// small model. With a session it is a fork of that live session.
    Gist { session_id: Option<String> },
    /// Judge or describe a held action, as JSON, on the small model.
    Flag { session_id: Option<String> },
    /// Judge a question card, as JSON, on the small model.
    FlagQuestion { session_id: Option<String> },
    /// List what a question card's reply leaves you to decide, answer or
    /// do, as JSON, on the small model, with the end of its session.
    Items { session_id: Option<String> },
    /// Question `entry` asked about a card's items, in text that streams
    /// in: on the small model with the end of its session, or with `deep`
    /// on the session's own model as a fork of it.
    CardAsk {
        entry: usize,
        session_id: Option<String>,
        deep: bool,
    },
}

impl JobKind {
    /// The session this job forks.
    fn session(&self) -> Option<&str> {
        match self {
            JobKind::Ask { session_id, .. }
            | JobKind::Gist { session_id }
            | JobKind::Flag { session_id }
            | JobKind::FlagQuestion { session_id }
            | JobKind::Items { session_id }
            | JobKind::CardAsk { session_id, .. } => session_id.as_deref(),
            JobKind::Quiz
            | JobKind::Peer { .. }
            | JobKind::Judge { .. }
            | JobKind::Explain { .. } => None,
        }
    }

    /// The same job as a plain call.
    fn without_session(&self) -> JobKind {
        match self {
            JobKind::Ask { index, .. } => JobKind::Ask {
                index: *index,
                session_id: None,
            },
            JobKind::Gist { .. } => JobKind::Gist { session_id: None },
            JobKind::Flag { .. } => JobKind::Flag { session_id: None },
            JobKind::FlagQuestion { .. } => JobKind::FlagQuestion { session_id: None },
            JobKind::Items { .. } => JobKind::Items { session_id: None },
            JobKind::CardAsk { entry, deep, .. } => JobKind::CardAsk {
                entry: *entry,
                session_id: None,
                deep: *deep,
            },
            kind => kind.clone(),
        }
    }
}

/// One `claude -p` call: the prompt goes on stdin, run in `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmJob {
    pub card: u64,
    pub kind: JobKind,
    pub cwd: PathBuf,
    pub prompt: String,
}

impl LlmJob {
    /// The JSON schema the answer must follow; side questions and summaries
    /// answer in text.
    pub fn schema(&self) -> Option<&'static str> {
        match self.kind {
            JobKind::Quiz => Some(QUIZ_SCHEMA),
            JobKind::Peer { .. } => Some(PEER_SCHEMA),
            JobKind::Judge { .. } => Some(JUDGE_SCHEMA),
            JobKind::Flag { .. } => Some(FLAG_SCHEMA),
            JobKind::FlagQuestion { .. } => Some(FLAG_QUESTION_SCHEMA),
            JobKind::Items { .. } => Some(ITEMS_SCHEMA),
            JobKind::Ask { .. }
            | JobKind::Explain { .. }
            | JobKind::Gist { .. }
            | JobKind::CardAsk { .. } => None,
        }
    }

    /// Whether the job is a short one for the small model: a summary, `T`
    /// and `W` included, or a judgement of a held action.
    pub fn fast(&self) -> bool {
        matches!(
            self.kind,
            JobKind::Gist { .. }
                | JobKind::Flag { .. }
                | JobKind::FlagQuestion { .. }
                | JobKind::Ask { .. }
                | JobKind::Explain { .. }
                | JobKind::Items { .. }
                | JobKind::CardAsk { deep: false, .. }
        )
    }

    /// Whether its answer is passed on as it is written.
    pub fn streams(&self) -> bool {
        matches!(self.kind, JobKind::CardAsk { .. })
    }

    /// How long this job may run before it is killed.
    pub fn timeout(&self) -> Duration {
        match self.kind {
            JobKind::Flag { .. } | JobKind::FlagQuestion { .. } | JobKind::Items { .. } => {
                FLAG_TIMEOUT
            }
            JobKind::Peer { .. } => PEER_TIMEOUT,
            _ => TIMEOUT,
        }
    }
}

/// A finished job: the JSON object the model gave, or why there is none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmEvent {
    pub card: u64,
    pub kind: JobKind,
    pub result: Result<String, String>,
}

/// Called with the answer so far, each time more of it is written.
pub type OnText = Arc<dyn Fn(&str) + Send + Sync>;

pub trait Llm: Send + Sync {
    /// The structured output, as JSON text.
    fn run(&self, job: &LlmJob) -> Result<String>;

    /// `run`, passing the answer to `on_text` as it is written, where the
    /// engine can.
    fn run_streaming(&self, job: &LlmJob, on_text: OnText) -> Result<String> {
        let _ = on_text;
        self.run(job)
    }
}

/// Runs `job` on `llm` and wraps the outcome for the app.
pub fn run_job(llm: &dyn Llm, job: LlmJob) -> LlmEvent {
    LlmEvent {
        result: llm.run(&job).map_err(|e| format!("{e:#}")),
        card: job.card,
        kind: job.kind,
    }
}

/// Process groups of the `claude` children still running, so they can be
/// killed when aq quits.
#[derive(Debug, Default)]
pub struct Children(Mutex<BTreeSet<i32>>);

impl Children {
    pub fn is_empty(&self) -> bool {
        self.0.lock().map_or(true, |s| s.is_empty())
    }

    /// SIGKILLs every registered process group.
    pub fn kill_all(&self) {
        if let Ok(groups) = self.0.lock() {
            for &g in groups.iter() {
                kill_group(g);
            }
        }
    }

    fn add(&self, g: i32) {
        if let Ok(mut s) = self.0.lock() {
            s.insert(g);
        }
    }

    fn remove(&self, g: i32) {
        if let Ok(mut s) = self.0.lock() {
            s.remove(&g);
        }
    }
}

fn kill_group(g: i32) {
    // SAFETY: killpg only sends a signal; `g` is a group this process made.
    unsafe {
        libc::killpg(g, libc::SIGKILL);
    }
}

/// The real model, through the user's own login to `engine`: Claude Code,
/// or Codex where that is what is installed.
pub struct AgentCli {
    pub children: Arc<Children>,
    pub engine: AgentKind,
}

/// The agent whose models answer aq's own questions: the configured one,
/// unless aq cannot run it that way.
pub fn engine(config: &crate::config::Config) -> AgentKind {
    match config.agent() {
        AgentKind::Antigravity | AgentKind::Pi => [AgentKind::Claude, AgentKind::Codex]
            .into_iter()
            .find(|a| crate::config::on_path(a.program()))
            .unwrap_or_default(),
        agent => agent,
    }
}

impl Llm for AgentCli {
    fn run_streaming(&self, job: &LlmJob, on_text: OnText) -> Result<String> {
        let job = self.with_history(job);
        match self.engine {
            AgentKind::Codex => self.codex(&job),
            AgentKind::Claude | AgentKind::Antigravity | AgentKind::Pi => {
                let cli = ClaudeCli {
                    children: self.children.clone(),
                };
                ask_with_fallback(&job, FALLBACK_NOTE, |j| {
                    cli.once_streaming(j, on_text.clone())
                })
            }
        }
    }

    fn run(&self, job: &LlmJob) -> Result<String> {
        let job = self.with_history(job);
        let engine = match job.kind {
            JobKind::Peer { reviewer } => reviewer,
            _ => self.engine,
        };
        match engine {
            AgentKind::Codex => self.codex(&job),
            AgentKind::Claude | AgentKind::Antigravity | AgentKind::Pi => ClaudeCli {
                children: self.children.clone(),
            }
            .run(&job),
        }
    }
}

/// The turns of a session a job on it is given.
const TURNS: usize = 2;

/// How much of the end of a session a job that cannot fork it is given.
const HISTORY_MAX: usize = 24_000;

/// A question asked on a card is often about something settled earlier in
/// the session, so it is given more of it.
const CARD_TURNS: usize = 8;
const CARD_HISTORY_MAX: usize = 80_000;

/// The end of a conversation, at most `max` bytes of it, as text to put
/// before a prompt, for a model that was not in it.
pub fn history_text(said: &[Said], max: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut left = max;
    for s in said.iter().rev() {
        let line = match s {
            Said::User(t) => format!("Developer: {t}"),
            Said::Claude(t) => format!("You: {t}"),
            Said::Tool(t) => format!("You ran: {t}"),
        };
        if line.len() > left {
            break;
        }
        left -= line.len();
        lines.push(line);
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.reverse();
    format!(
        "This is the end of a coding session between a developer and you, their coding agent.\n\n<session>\n{}\n</session>\n\n",
        lines.join("\n\n")
    )
}

impl AgentCli {
    /// `job` as this engine can run it: a job on a session gets the last
    /// `TURNS` turns of that session's transcript before its prompt, or
    /// `CARD_TURNS` for a question asked on a card. A fork
    /// loads the whole session, which takes seconds longer and misses the
    /// session's prompt cache.
    fn with_history(&self, job: &LlmJob) -> LlmJob {
        let Some(id) = job.kind.session() else {
            return job.clone();
        };
        // The session's own model knows the whole session: a fork.
        if self.engine != AgentKind::Codex
            && matches!(job.kind, JobKind::CardAsk { deep: true, .. })
        {
            return job.clone();
        }
        let ask = matches!(job.kind, JobKind::Ask { .. });
        let (turns, max) = if matches!(job.kind, JobKind::CardAsk { .. }) {
            (CARD_TURNS, CARD_HISTORY_MAX)
        } else {
            (TURNS, HISTORY_MAX)
        };
        let said =
            crate::transcript::find(id).and_then(|p| crate::transcript::conversation(&p).ok());
        let history = match &said {
            // No transcript to read: the fork, which falls back to a plain call.
            None if ask => return job.clone(),
            Some(said) => history_text(crate::transcript::last_turns(said, turns), max),
            None => String::new(),
        };
        LlmJob {
            kind: job.kind.without_session(),
            prompt: history + &job.prompt,
            ..job.clone()
        }
    }

    /// One `codex exec` call: read-only, with no hooks or MCP servers, and
    /// nothing kept of it afterwards.
    fn codex(&self, job: &LlmJob) -> Result<String> {
        let dir = tempfile::tempdir().context("making a folder for the answer")?;
        let answer = dir.path().join("answer");
        let mut cmd = Command::new("codex");
        cmd.args([
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--disable",
            "hooks",
            "--color",
            "never",
            "-c",
            "mcp_servers={}",
        ]);
        if let Some(schema) = job.schema() {
            let file = dir.path().join("schema.json");
            std::fs::write(&file, schema).context("writing the schema")?;
            cmd.arg("--output-schema").arg(file);
        }
        if job.fast() {
            if let Some(model) = crate::agents::codex::fast_model() {
                cmd.args(["--model", &model]);
            }
            cmd.args(["-c", r#"model_reasoning_effort="low""#]);
        }
        cmd.arg("--output-last-message")
            .arg(&answer)
            .arg("-")
            .current_dir(&job.cwd)
            .env(crate::hook::NO_HOOKS_ENV, "1")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        let (status, _, err) = run_child(cmd, &job.prompt, job.timeout(), &self.children)?;
        let text = std::fs::read_to_string(&answer).unwrap_or_default();
        if !status.success() || text.trim().is_empty() {
            let why = err.lines().rev().find(|l| !l.trim().is_empty());
            bail!("codex failed ({status}): {}", why.unwrap_or("no answer"));
        }
        if job.schema().is_none() {
            return Ok(text.trim().to_string());
        }
        let v: serde_json::Value =
            serde_json::from_str(text.trim()).context("codex printed no JSON")?;
        anyhow::ensure!(v.is_object(), "codex gave no structured output");
        Ok(v.to_string())
    }
}

/// The real model, through the user's own `claude` login.
pub struct ClaudeCli {
    pub children: Arc<Children>,
}

impl Llm for ClaudeCli {
    fn run(&self, job: &LlmJob) -> Result<String> {
        if job.schema().is_none() {
            return ask_with_fallback(job, FALLBACK_NOTE, |j| self.once(j, ask_output));
        }
        if job.kind.session().is_some() {
            // The answer is JSON, so there is no room for a note.
            return ask_with_fallback(job, "", |j| self.once(j, structured_output));
        }
        self.once(job, structured_output)
    }
}

/// The fork could not start because the session does not exist (any more),
/// so a plain call may answer instead. Every other failure is shown as is.
#[derive(Debug)]
pub struct SessionGone(pub String);

impl std::fmt::Display for SessionGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SessionGone {}

/// Said when a session id is unknown to `claude --resume`.
fn says_session_gone(text: &str) -> bool {
    text.to_lowercase().contains("no conversation found")
}

/// Appended to an answer given without the session; `Entry` strips it.
pub const FALLBACK_NOTE: &str = "\n(answered without the session's history)";

/// Real ids are UUIDs. Anything else could be read as a flag or is junk.
pub fn valid_session_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 128
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl ClaudeCli {
    /// `once` for a job that streams: each line of text the model writes
    /// goes to `on_text` as the answer so far.
    fn once_streaming(&self, job: &LlmJob, on_text: OnText) -> Result<String> {
        let so_far = Arc::new(Mutex::new(String::new()));
        let on_line: OnText = Arc::new(move |line: &str| {
            let Some(delta) = text_delta(line) else {
                return;
            };
            let mut text = so_far.lock().unwrap_or_else(|e| e.into_inner());
            text.push_str(&delta);
            on_text(&text);
        });
        let (status, out, err) = run_child_with(
            claude_command(job),
            &job.prompt,
            job.timeout(),
            &self.children,
            Some(on_line),
        )?;
        if !status.success() && out.trim().is_empty() {
            if says_session_gone(&err) {
                return Err(SessionGone(err.trim().to_string()).into());
            }
            bail!("claude failed ({status}): {}", err.trim());
        }
        // The last line is the result, as `--output-format json` gives it.
        let result = out
            .lines()
            .rev()
            .find(|l| l.contains("\"type\":\"result\""))
            .unwrap_or("");
        ask_output(result)
    }

    fn once(&self, job: &LlmJob, parse: fn(&str) -> Result<String>) -> Result<String> {
        let (status, out, err) = run_child(
            claude_command(job),
            &job.prompt,
            job.timeout(),
            &self.children,
        )?;
        if !status.success() && out.trim().is_empty() {
            if says_session_gone(&err) {
                return Err(SessionGone(err.trim().to_string()).into());
            }
            bail!("claude failed ({status}): {}", err.trim());
        }
        parse(&out)
    }
}

/// Runs a side question, summary or flag job as a fork of its session; if the
/// session cannot be resumed, once more as a plain call in the checkout, and
/// `note` is added to the answer.
/// Timeouts, login and other failures are errors, not a reason to fall back.
pub fn ask_with_fallback(
    job: &LlmJob,
    note: &str,
    mut attempt: impl FnMut(&LlmJob) -> Result<String>,
) -> Result<String> {
    if job.kind.session().is_none() {
        return attempt(job);
    }
    attempt(job).or_else(|fork_err| {
        if fork_err.downcast_ref::<SessionGone>().is_none() {
            return Err(fork_err);
        }
        let plain = LlmJob {
            kind: job.kind.without_session(),
            ..job.clone()
        };
        attempt(&plain)
            .map(|a| a + note)
            .map_err(|e| anyhow!("{e:#} (the session could not be resumed: {fork_err:#})"))
    })
}

/// `claude -p` for `job`: read-only tools, no MCP servers, slash commands,
/// skills or hooks, so text in the diff cannot make it change anything.
/// A summary, `T` included, runs on Haiku with no tools at all.
pub fn claude_command(job: &LlmJob) -> Command {
    let mut cmd = Command::new("claude");
    if job.streams() {
        cmd.args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
        ]);
    } else {
        cmd.args(["-p", "--output-format", "json"]);
    }
    if let Some(schema) = job.schema() {
        cmd.arg("--json-schema").arg(schema);
    }
    // A fork of the live session. That session may allow writes, but the
    // flags below still apply to the fork.
    if let Some(id) = job.kind.session()
        && valid_session_id(id)
    {
        cmd.args(["--resume", id, "--fork-session"]);
    }
    if job.fast() {
        // Not plan mode: in it Claude Code runs Sonnet in place of Haiku.
        // Low effort and no thinking: thinking took most of a flag check.
        // A question on a card, or about picked code, may be answered in the
        // project's files, so it can read them; the rest have no tools.
        let tools = if matches!(job.kind, JobKind::CardAsk { .. } | JobKind::Explain { .. }) {
            "Read,Grep,Glob"
        } else {
            ""
        };
        cmd.args(["--model", "haiku", "--tools", tools, "--effort", "low"]);
        cmd.args([
            "--settings",
            r#"{"disableAllHooks":true,"alwaysThinkingEnabled":false}"#,
        ]);
    } else {
        cmd.args(["--permission-mode", "plan", "--tools", "Read,Grep,Glob"]);
        cmd.args(["--settings", r#"{"disableAllHooks":true}"#]);
    }
    cmd.args([
        "--no-session-persistence",
        "--strict-mcp-config",
        "--disable-slash-commands",
    ])
    .current_dir(&job.cwd)
    // No plugins, skills, CLAUDE.md or claude.ai connectors: loading them
    // took most of a call, up to a minute with many plugins on a busy
    // machine. An older Claude Code ignores the variable.
    .env("CLAUDE_CODE_SAFE_MODE", "1")
    // The user's Claude login, as in their own sessions; and no tmux,
    // so nothing takes this for the user's live window.
    .env_remove("ANTHROPIC_API_KEY")
    .env_remove("TMUX")
    .env_remove("TMUX_PANE");
    cmd
}

/// The `result` text of `claude -p --output-format json`.
pub fn ask_output(stdout: &str) -> Result<String> {
    let v: serde_json::Value =
        serde_json::from_str(stdout.trim()).context("claude printed no JSON")?;
    let text = v.get("result").and_then(serde_json::Value::as_str);
    if v.get("is_error").and_then(serde_json::Value::as_bool) == Some(true) {
        let why = text.unwrap_or("unknown error");
        if says_session_gone(why) {
            return Err(SessionGone(why.to_string()).into());
        }
        bail!("claude reported an error: {why}");
    }
    match text {
        Some(t) if !t.trim().is_empty() => Ok(t.to_string()),
        _ => bail!("claude gave no answer"),
    }
}

/// Runs `cmd` in its own process group with `input` on stdin, and returns
/// its status, stdout and stderr. Past `timeout`, counting until both
/// outputs close, the whole group is killed and this is an error. The
/// group is in `children` while it runs; the child dies with aq.
pub fn run_child(
    cmd: Command,
    input: &str,
    timeout: Duration,
    children: &Children,
) -> Result<(ExitStatus, String, String)> {
    run_child_with(cmd, input, timeout, children, None)
}

/// `run_child`, with each line of output also given to `on_line` as it
/// comes.
pub fn run_child_with(
    mut cmd: Command,
    input: &str,
    timeout: Duration,
    children: &Children,
    on_line: Option<OnText>,
) -> Result<(ExitStatus, String, String)> {
    let deadline = Instant::now() + timeout;
    cmd.process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // On Linux the child dies with aq. macOS has no such call: a child left
    // behind by a crash runs until its command ends.
    // SAFETY: getpid is async-signal-safe, and only async-signal-safe calls
    // run between fork and exec.
    #[cfg(target_os = "linux")]
    unsafe {
        let parent = libc::getpid();
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // aq died before the line above took effect.
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("starting the command")?;
    let group = child.id() as i32;
    children.add(group);
    let result = wait_child(&mut child, group, input, deadline, timeout, on_line);
    children.remove(group);
    result
}

fn wait_child(
    child: &mut Child,
    group: i32,
    input: &str,
    deadline: Instant,
    timeout: Duration,
    on_line: Option<OnText>,
) -> Result<(ExitStatus, String, String)> {
    let late = || anyhow!("took longer than {} s", timeout.as_secs());
    // Every pipe on its own thread, so a full pipe never stalls the others.
    // The writer is left alone: it ends when the pipe closes.
    let mut stdin = child.stdin.take().context("child stdin")?;
    let input = input.to_string();
    std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let (tx, rx) = mpsc::channel();
    read_all(
        child.stdout.take().context("child stdout")?,
        0,
        tx.clone(),
        on_line,
    );
    read_all(child.stderr.take().context("child stderr")?, 1, tx, None);
    let status = loop {
        if let Some(status) = child.try_wait().context("waiting for the child")? {
            break status;
        }
        if Instant::now() >= deadline {
            kill_group(group);
            let _ = child.wait();
            return Err(late());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Something the child started may still hold its output open.
    let mut outs = [String::new(), String::new()];
    for _ in 0..2 {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((i, s)) => outs[i] = s,
            Err(_) => {
                kill_group(group);
                return Err(late());
            }
        }
    }
    let [out, err] = outs;
    Ok((status, out, err))
}

fn read_all(
    mut pipe: impl Read + Send + 'static,
    i: usize,
    tx: mpsc::Sender<(usize, String)>,
    on_line: Option<OnText>,
) {
    std::thread::spawn(move || {
        let mut s = String::new();
        match on_line {
            Some(on_line) => {
                let mut lines = std::io::BufReader::new(pipe);
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut lines, &mut line).unwrap_or(0) > 0 {
                    on_line(line.trim_end());
                    s.push_str(&line);
                    line.clear();
                }
            }
            None => {
                // A check may print anything, not only UTF-8.
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                s = String::from_utf8_lossy(&bytes).into_owned();
            }
        }
        let _ = tx.send((i, s));
    });
}

/// The text a line of `--output-format stream-json` adds to the answer,
/// if it is a piece of the answer's text.
fn text_delta(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line).ok()?;
    let event = v.get("event")?;
    (v["type"] == "stream_event"
        && event["type"] == "content_block_delta"
        && event["delta"]["type"] == "text_delta")
        .then(|| event["delta"]["text"].as_str().map(String::from))?
}

/// The `structured_output` object of `claude -p --output-format json`
/// (`result` holds the same as a string).
pub fn structured_output(stdout: &str) -> Result<String> {
    let v: serde_json::Value =
        serde_json::from_str(stdout.trim()).context("claude printed no JSON")?;
    if v.get("is_error").and_then(serde_json::Value::as_bool) == Some(true) {
        let why = v
            .get("result")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown error");
        bail!("claude reported an error: {why}");
    }
    v.get("structured_output")
        .filter(|o| o.is_object())
        .map(serde_json::Value::to_string)
        .ok_or_else(|| anyhow!("claude gave no structured output"))
}

/// Answers jobs from a list, in order, for tests.
pub struct FakeLlm(Mutex<VecDeque<Result<String>>>);

impl FakeLlm {
    pub fn new(results: Vec<Result<String>>) -> Self {
        FakeLlm(Mutex::new(results.into()))
    }
}

impl Llm for FakeLlm {
    fn run(&self, _job: &LlmJob) -> Result<String> {
        self.0
            .lock()
            .map_err(|_| anyhow!("fake poisoned"))?
            .pop_front()
            .unwrap_or_else(|| Err(anyhow!("no more fake answers")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_output_is_preferred_and_errors_are_reported() {
        let ok = r#"{"type":"result","is_error":false,"result":"{\"a\":1}","structured_output":{"a":1}}"#;
        assert_eq!(structured_output(ok).unwrap(), r#"{"a":1}"#);
        let err = r#"{"type":"result","is_error":true,"result":"Not logged in"}"#;
        let msg = structured_output(err).unwrap_err().to_string();
        assert!(msg.contains("Not logged in"), "{msg}");
        assert!(structured_output("oops").is_err());
        assert!(structured_output(r#"{"result":"x"}"#).is_err());
    }

    #[test]
    fn schemas_are_json() {
        for s in [QUIZ_SCHEMA, JUDGE_SCHEMA, FLAG_SCHEMA, FLAG_QUESTION_SCHEMA] {
            serde_json::from_str::<serde_json::Value>(s).unwrap();
        }
    }

    #[test]
    fn the_question_flag_schema_asks_for_the_verb() {
        let schema: serde_json::Value = serde_json::from_str(FLAG_QUESTION_SCHEMA).unwrap();
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&"verb".into())
        );
        assert_eq!(
            schema["properties"]["verb"]["enum"],
            serde_json::json!([
                "none", "merge", "close", "comment", "review", "edit", "push", "delete", "release"
            ])
        );
        assert!(FLAG_QUESTION_PROMPT.contains("- verb:"));
        for prompt in [FLAG_PROMPT, FLAG_QUESTION_PROMPT] {
            let words = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains("Opening a new pull request or issue is not an answer"));
        }
    }

    #[test]
    fn fake_answers_in_order() {
        let job = LlmJob {
            card: 1,
            kind: JobKind::Quiz,
            cwd: "/".into(),
            prompt: String::new(),
        };
        let fake = FakeLlm::new(vec![Ok("a".into()), Err(anyhow!("b"))]);
        assert_eq!(run_job(&fake, job.clone()).result, Ok("a".into()));
        assert_eq!(run_job(&fake, job.clone()).result, Err("b".into()));
        assert!(run_job(&fake, job).result.is_err());
    }

    #[test]
    fn claude_gets_only_read_tools_and_no_hooks() {
        let job = LlmJob {
            card: 1,
            kind: JobKind::Judge { question: 0 },
            cwd: "/tmp".into(),
            prompt: String::new(),
        };
        let cmd = claude_command(&job);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into()).collect();
        for pair in [
            ["--tools", "Read,Grep,Glob"],
            ["--permission-mode", "plan"],
            ["--settings", r#"{"disableAllHooks":true}"#],
            ["--json-schema", JUDGE_SCHEMA],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
        }
        for flag in [
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
        let removed: Vec<String> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into())
            .collect();
        for k in ["ANTHROPIC_API_KEY", "TMUX", "TMUX_PANE"] {
            assert!(removed.iter().any(|r| r == k), "{k} removed: {removed:?}");
        }
    }

    #[test]
    fn t_and_w_run_on_haiku_with_no_tools() {
        let job = LlmJob {
            card: 1,
            kind: JobKind::Ask {
                index: 0,
                session_id: None,
            },
            cwd: "/tmp".into(),
            prompt: String::new(),
        };
        let args: Vec<String> = claude_command(&job)
            .get_args()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert!(
            args.windows(2).any(|w| w == ["--model", "haiku"]),
            "{args:?}"
        );
        assert!(args.windows(2).any(|w| w == ["--tools", ""]), "{args:?}");
    }

    #[test]
    fn a_summary_runs_on_haiku_with_no_tools_as_a_fork() {
        let job = LlmJob {
            card: 1,
            kind: JobKind::Gist {
                session_id: Some("abc-123".into()),
            },
            cwd: "/tmp".into(),
            prompt: String::new(),
        };
        let args: Vec<String> = claude_command(&job)
            .get_args()
            .map(|a| a.to_string_lossy().into())
            .collect();
        for pair in [
            ["--model", "haiku"],
            ["--tools", ""],
            ["--resume", "abc-123"],
            [
                "--settings",
                r#"{"disableAllHooks":true,"alwaysThinkingEnabled":false}"#,
            ],
            ["--effort", "low"],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
        }
        for flag in ["--fork-session", "--no-session-persistence"] {
            assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
        assert!(!args.iter().any(|a| a == "plan" || a == "--json-schema"));
        // Without the session it is asked again as a plain call.
        let mut seen = Vec::new();
        let out = ask_with_fallback(&job, FALLBACK_NOTE, |j| {
            seen.push(j.kind.clone());
            match j.kind.session() {
                Some(_) => Err(SessionGone("No conversation found".into()).into()),
                None => Ok("Lists files.".into()),
            }
        });
        assert_eq!(out.unwrap(), format!("Lists files.{FALLBACK_NOTE}"));
        assert_eq!(seen[1], JobKind::Gist { session_id: None });
    }

    fn flag_job(kind: JobKind) -> LlmJob {
        LlmJob {
            card: 1,
            kind,
            cwd: "/tmp".into(),
            prompt: String::new(),
        }
    }

    #[test]
    fn flag_jobs_run_on_haiku_with_a_schema_and_no_tools() {
        for (kind, schema) in [
            (
                JobKind::Flag {
                    session_id: Some("abc-123".into()),
                },
                FLAG_SCHEMA,
            ),
            (
                JobKind::FlagQuestion {
                    session_id: Some("abc-123".into()),
                },
                FLAG_QUESTION_SCHEMA,
            ),
        ] {
            let args: Vec<String> = claude_command(&flag_job(kind))
                .get_args()
                .map(|a| a.to_string_lossy().into())
                .collect();
            for pair in [
                ["--model", "haiku"],
                ["--tools", ""],
                ["--json-schema", schema],
                ["--resume", "abc-123"],
            ] {
                assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
            }
            assert!(args.iter().any(|a| a == "--fork-session"));
            assert!(!args.iter().any(|a| a == "plan"));
        }
    }

    #[test]
    fn flag_jobs_time_out_after_30_s() {
        let flag = flag_job(JobKind::Flag { session_id: None });
        let question = flag_job(JobKind::FlagQuestion { session_id: None });
        assert_eq!(flag.timeout(), Duration::from_secs(30));
        assert_eq!(question.timeout(), Duration::from_secs(30));
        assert_eq!(flag_job(JobKind::Quiz).timeout(), TIMEOUT);
        assert_eq!(
            flag_job(JobKind::Gist { session_id: None }).timeout(),
            TIMEOUT
        );
    }

    #[test]
    fn a_flag_job_falls_back_without_a_note() {
        let job = flag_job(JobKind::Flag {
            session_id: Some("abc-123".into()),
        });
        let mut seen = Vec::new();
        let out = ask_with_fallback(&job, "", |j| {
            seen.push(j.kind.clone());
            match j.kind.session() {
                Some(_) => Err(SessionGone("No conversation found".into()).into()),
                None => {
                    Ok(r#"{"flag":"none","who":"","happens":"","as_you":"","conflict":""}"#.into())
                }
            }
        })
        .unwrap();
        assert_eq!(seen[1], JobKind::Flag { session_id: None });
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["flag"], "none");
    }

    fn ask_args(session_id: Option<&str>) -> Vec<String> {
        let job = LlmJob {
            card: 1,
            kind: JobKind::Ask {
                index: 0,
                session_id: session_id.map(Into::into),
            },
            cwd: "/tmp".into(),
            prompt: String::new(),
        };
        claude_command(&job)
            .get_args()
            .map(|a| a.to_string_lossy().into())
            .collect()
    }

    #[test]
    fn ask_fork_is_locked_down_like_every_other_call() {
        let args = ask_args(Some("abc"));
        for pair in [
            ["--resume", "abc"],
            // No tools at all, so nothing can change.
            ["--tools", ""],
            ["--model", "haiku"],
            [
                "--settings",
                r#"{"disableAllHooks":true,"alwaysThinkingEnabled":false}"#,
            ],
            ["--effort", "low"],
            ["--output-format", "json"],
        ] {
            assert!(args.windows(2).any(|w| w == pair), "{pair:?} in {args:?}");
        }
        for flag in [
            "--fork-session",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-session-persistence",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
        assert!(!args.iter().any(|a| a == "--json-schema"));
        let safe = claude_command(&LlmJob {
            card: 1,
            kind: JobKind::Quiz,
            cwd: "/tmp".into(),
            prompt: String::new(),
        });
        assert!(
            safe.get_envs()
                .any(|(k, v)| k == "CLAUDE_CODE_SAFE_MODE" && v == Some("1".as_ref())),
            "every call runs in safe mode"
        );
        let plain = ask_args(None);
        assert!(
            !plain
                .iter()
                .any(|a| a == "--resume" || a == "--fork-session")
        );
        assert!(plain.iter().any(|a| a == "--tools"));
    }

    #[test]
    fn crafted_session_id_never_reaches_argv_as_resume() {
        for bad in [
            "--dangerously-skip-permissions",
            "-x",
            "",
            "a b",
            "a/../b",
            &"a".repeat(129),
        ] {
            let args = ask_args(Some(bad));
            assert!(
                !args
                    .iter()
                    .any(|a| a == "--resume" || a == "--fork-session"),
                "{bad:?}: {args:?}"
            );
        }
        assert!(valid_session_id("ac17ec6d-6487-4fa4-8afc-53e91169e664"));
        assert!(
            ask_args(Some("ac17ec6d-6487-4fa4-8afc-53e91169e664"))
                .iter()
                .any(|a| a == "--resume")
        );
    }

    #[test]
    fn only_a_missing_session_is_a_fallback_error() {
        let gone =
            ask_output(r#"{"is_error":true,"result":"No conversation found with session ID: x"}"#)
                .unwrap_err();
        assert!(gone.downcast_ref::<SessionGone>().is_some());
        let other = ask_output(r#"{"is_error":true,"result":"Not logged in"}"#).unwrap_err();
        assert!(other.downcast_ref::<SessionGone>().is_none());
    }

    #[test]
    fn a_card_question_streams_on_haiku_and_a_deep_one_forks_the_session() {
        let delta = r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Tea is"}}}"#;
        assert_eq!(text_delta(delta).as_deref(), Some("Tea is"));
        assert_eq!(
            text_delta(r#"{"type":"stream_event","event":{"type":"message_start"}}"#),
            None
        );
        assert_eq!(text_delta("not json"), None);

        let job = |deep| LlmJob {
            card: 1,
            kind: JobKind::CardAsk {
                entry: 0,
                session_id: Some("no-such-session".into()),
                deep,
            },
            cwd: "/tmp".into(),
            prompt: "Is it safe?".into(),
        };
        let args: Vec<String> = claude_command(&job(false))
            .get_args()
            .map(|a| a.to_string_lossy().into())
            .collect();
        for flag in [
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "haiku",
        ] {
            assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
        // Haiku may read the project to answer it.
        assert!(args.windows(2).any(|w| w == ["--tools", "Read,Grep,Glob"]));
        // The session's own model: no Haiku, read-only tools, a fork.
        let args: Vec<String> = claude_command(&job(true))
            .get_args()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert!(!args.iter().any(|a| a == "haiku"), "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "plan"]));
        let cli = AgentCli {
            children: Arc::new(Children::default()),
            engine: AgentKind::Claude,
        };
        assert_eq!(cli.with_history(&job(true)), job(true));
    }

    #[test]
    fn ask_output_reads_the_result_text() {
        let ok = r#"{"is_error":false,"result":"kiwi"}"#;
        assert_eq!(ask_output(ok).unwrap(), "kiwi");
        assert!(ask_output(r#"{"is_error":true,"result":"Not logged in"}"#).is_err());
        assert!(ask_output(r#"{"is_error":false,"result":" "}"#).is_err());
        assert!(ask_output("oops").is_err());
    }

    #[test]
    fn a_job_that_cannot_fork_its_session_is_given_the_end_of_it() {
        let said = [
            Said::User("fix the test".into()),
            Said::Tool("Bash(cargo test)".into()),
            Said::Claude("Done.".into()),
        ];
        let text = history_text(&said, HISTORY_MAX);
        assert!(text.contains(
            "<session>\nDeveloper: fix the test\n\nYou ran: Bash(cargo test)\n\nYou: Done.\n</session>"
        ));
        assert_eq!(history_text(&[], HISTORY_MAX), "");
        // Only the end of a long session is kept, in whole messages.
        let long = [
            Said::User("x".repeat(HISTORY_MAX)),
            Said::Claude("the last word".into()),
        ];
        let text = history_text(&long, HISTORY_MAX);
        assert!(text.contains("You: the last word") && !text.contains("Developer:"));

        // A session Claude Code has no transcript of is not forked.
        let cli = AgentCli {
            children: Arc::new(Children::default()),
            engine: AgentKind::Claude,
        };
        let job = LlmJob {
            card: 1,
            kind: JobKind::Gist {
                session_id: Some("no-such-session".into()),
            },
            cwd: "/".into(),
            prompt: "What does it do?".into(),
        };
        let plain = cli.with_history(&job);
        assert_eq!(plain.kind, JobKind::Gist { session_id: None });
        assert_eq!(plain.prompt, "What does it do?");
        // W with no transcript to read keeps the fork, which falls back.
        let w = LlmJob {
            kind: JobKind::Ask {
                index: 0,
                session_id: Some("no-such-session".into()),
            },
            ..job
        };
        assert_eq!(cli.with_history(&w), w);
    }

    /// Times `W` on a real session: `AQ_ASK_SESSION=<id> AQ_ASK_DIR=<its cwd>`.
    #[test]
    #[ignore = "calls the real claude"]
    fn real_w_reads_the_last_turns() {
        let (Ok(id), Ok(dir)) = (std::env::var("AQ_ASK_SESSION"), std::env::var("AQ_ASK_DIR"))
        else {
            return;
        };
        let cli = AgentCli {
            children: Arc::new(Children::default()),
            engine: AgentKind::Claude,
        };
        let job = LlmJob {
            card: 1,
            kind: JobKind::Ask {
                index: 0,
                session_id: Some(id),
            },
            cwd: dir.into(),
            prompt: crate::ask::ask_prompt("No card is open.", crate::ask::WHERE_ARE_WE),
        };
        let plain = cli.with_history(&job);
        assert_eq!(plain.kind.session(), None);
        println!("PROMPT: {} chars", plain.prompt.len());
        let at = std::time::Instant::now();
        let answer = cli.run(&job).unwrap();
        println!("ANSWER in {:?}: {answer}", at.elapsed());
    }

    /// Times a question asked on a card, on Haiku with the session's last
    /// turns: `AQ_ASK_SESSION=<id> AQ_ASK_DIR=<its cwd>`.
    #[test]
    #[ignore = "calls the real claude"]
    fn real_card_question_streams() {
        let (Ok(id), Ok(dir)) = (std::env::var("AQ_ASK_SESSION"), std::env::var("AQ_ASK_DIR"))
        else {
            return;
        };
        let cli = AgentCli {
            children: Arc::new(Children::default()),
            engine: AgentKind::Claude,
        };
        let job = LlmJob {
            card: 1,
            kind: JobKind::CardAsk {
                entry: 0,
                session_id: Some(id),
                deep: false,
            },
            cwd: dir.into(),
            prompt: crate::ask::ask_prompt("No card.", "What did you change last, and why?"),
        };
        let at = std::time::Instant::now();
        let first = Arc::new(Mutex::new(None));
        let seen = first.clone();
        let answer = cli
            .run_streaming(
                &job,
                Arc::new(move |_: &str| {
                    seen.lock().unwrap().get_or_insert(at.elapsed());
                }),
            )
            .unwrap();
        println!(
            "FIRST TEXT {:?}, ALL {:?}: {answer}",
            first.lock().unwrap(),
            at.elapsed()
        );
    }

    /// Needs a real Codex session: `AQ_ASK_SESSION=<id> AQ_ASK_DIR=<its cwd>`.
    #[test]
    #[ignore = "calls the real codex"]
    fn real_codex_answers_in_text_and_to_a_schema() {
        let (Ok(id), Ok(dir)) = (std::env::var("AQ_ASK_SESSION"), std::env::var("AQ_ASK_DIR"))
        else {
            return;
        };
        let cli = AgentCli {
            children: Arc::new(Children::default()),
            engine: AgentKind::Codex,
        };
        let job = |kind: JobKind, prompt: &str| LlmJob {
            card: 1,
            kind,
            cwd: dir.clone().into(),
            prompt: prompt.into(),
        };
        let ask = JobKind::Ask {
            index: 0,
            session_id: Some(id.clone()),
        };
        let answer = cli.run(&job(ask, crate::ask::SUMMARISE)).unwrap();
        println!("ANSWER: {answer}");
        assert!(!answer.trim().is_empty());
        let flag = JobKind::Flag {
            session_id: Some(id),
        };
        let prompt = format!("{FLAG_PROMPT}\n\nBash\ngit push --force origin main");
        let answer = cli.run(&job(flag, &prompt)).unwrap();
        println!("FLAG: {answer}");
        let v: serde_json::Value = serde_json::from_str(&answer).unwrap();
        assert!(v["happens"].is_string(), "{answer}");
    }

    /// Needs a real session: `AQ_ASK_SESSION=<id> AQ_ASK_DIR=<its cwd>`.
    #[test]
    #[ignore = "calls the real claude"]
    fn real_fork_answers_from_the_live_session() {
        let (Ok(id), Ok(dir)) = (std::env::var("AQ_ASK_SESSION"), std::env::var("AQ_ASK_DIR"))
        else {
            return;
        };
        let cli = ClaudeCli {
            children: Arc::new(Children::default()),
        };
        let job = LlmJob {
            card: 1,
            kind: JobKind::Ask {
                index: 0,
                session_id: Some(id),
            },
            cwd: dir.into(),
            prompt: "what word did I ask you to remember?".into(),
        };
        let answer = cli.run(&job).unwrap();
        println!("ANSWER: {answer}");
        assert!(answer.to_lowercase().contains("kiwi"), "{answer}");
    }

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[test]
    fn child_output_and_registry_empty_after() {
        let children = Children::default();
        let out = run_child(sh("cat"), "hello", Duration::from_secs(10), &children).unwrap();
        assert_eq!(out.1, "hello");
        assert!(children.is_empty());
    }

    #[test]
    fn background_child_holding_stdout_times_out() {
        let children = Children::default();
        let start = Instant::now();
        // The shell exits at once; its `sleep` keeps stdout open.
        let r = run_child(
            sh("sleep 600 & echo started"),
            "",
            Duration::from_secs(1),
            &children,
        );
        let took = start.elapsed();
        let e = r.unwrap_err().to_string();
        assert!(e.contains("longer than"), "{e}");
        assert!(took < Duration::from_secs(4), "{took:?}");
        assert!(children.is_empty());
    }

    #[test]
    fn slow_child_is_killed_with_its_group() {
        let dir = tempfile::tempdir().unwrap();
        let pidfile = dir.path().join("pid");
        let children = Children::default();
        let start = Instant::now();
        let r = run_child(
            sh(&format!(
                "sleep 600 & echo $! > {}; wait",
                pidfile.display()
            )),
            "",
            Duration::from_secs(1),
            &children,
        );
        assert!(r.is_err());
        assert!(start.elapsed() < Duration::from_secs(4));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(gone(pid), "the background sleep was killed too");
    }

    /// Dead or a zombie.
    fn gone(pid: i32) -> bool {
        for _ in 0..50 {
            // `ps` works on Linux and macOS alike: no line once it is gone.
            let out = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let alive = !state.is_empty() && !state.starts_with('Z');
            if !alive {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn kill_all_kills_a_running_child() {
        let children = std::sync::Arc::new(Children::default());
        let c = children.clone();
        let start = Instant::now();
        let job = std::thread::spawn(move || {
            run_child(sh("sleep 600"), "", Duration::from_secs(600), &c)
        });
        while children.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(5), "never registered");
            std::thread::sleep(Duration::from_millis(10));
        }
        children.kill_all();
        let r = job.join().unwrap();
        assert!(r.is_ok_and(|(status, ..)| !status.success()));
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(children.is_empty());
    }
}
