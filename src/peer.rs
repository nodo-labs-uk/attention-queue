//! Peer mode: when a session finishes a turn, an agent from another
//! provider reviews the change and its comments go back to the session,
//! until the reviewer approves or the rounds run out.
//!
//! Only the session writes files. The reviewer reads a copy of the finished
//! turn, and a review of files that have changed since is thrown away, so
//! the two never work over each other. Pure: the git work and the model
//! call are effects.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::agents::{Agent, AgentStatus, plain_screen};
use crate::app::{App, Effect, ReviewRequest, project_name};
use crate::git::FileDiff;
use crate::git::diff::{DiffLine, FileStatus};
use crate::llm::PEER_PROMPT;
use crate::model::{AgentId, AgentKind, CardKind, Checkout, Mode};
use crate::quiz::{DIFF_CAP, diff_text, fenced};
use crate::review::{Comment, LastRound, Side, comment_list, file_path};
use crate::visible::visible_lines;

/// The agents that can review, in the order they are tried.
pub const REVIEWERS: [AgentKind; 2] = [AgentKind::Claude, AgentKind::Codex];

/// The start of a message that carries a reviewer's comments, by which it
/// is told from what the developer asked for.
pub const MESSAGE_START: &str = "aq peer review:";

/// How many times in a row a review is started again because the files
/// changed under it, before the change is handed to you.
const RESTARTS_MAX: u32 = 2;

/// At most this many comments of one review are used, each cut to this
/// many characters.
const COMMENTS_MAX: usize = 20;
const BODY_MAX: usize = 2000;

/// How much of the end of a failed check's output the session is given, in
/// characters.
const OUTPUT_MAX: usize = 6000;

/// Who made a model. Two agents are peers only when theirs differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Maker {
    Anthropic,
    OpenAi,
    Google,
    Other,
}

/// Who made the model that `kind` runs. Pi runs anyone's, so its session
/// says: `model` is the provider and the model of its last reply.
pub fn maker(kind: AgentKind, model: Option<&(String, String)>) -> Maker {
    match kind {
        AgentKind::Claude => Maker::Anthropic,
        AgentKind::Codex => Maker::OpenAi,
        AgentKind::Antigravity => Maker::Google,
        AgentKind::Pi => {
            // The model first: a provider such as OpenRouter sells them all.
            let Some((provider, model)) = model else {
                return Maker::Other;
            };
            let named = |s: &str| {
                let s = s.to_lowercase();
                let has = |words: &[&str]| words.iter().any(|w| s.contains(w));
                if has(&["claude", "anthropic"]) {
                    Some(Maker::Anthropic)
                } else if has(&["gpt", "codex", "openai"]) {
                    Some(Maker::OpenAi)
                } else if has(&["gemini", "google"]) {
                    Some(Maker::Google)
                } else {
                    None
                }
            };
            named(model)
                .or_else(|| named(provider))
                .unwrap_or(Maker::Other)
        }
    }
}

/// The agent to review what a model of `writer`'s wrote: the one `set`, or
/// else the first there is, that is `installed` and not of the same maker.
pub fn pick_reviewer(
    writer: Maker,
    set: Option<AgentKind>,
    installed: impl Fn(AgentKind) -> bool,
) -> Option<AgentKind> {
    set.into_iter()
        .chain(REVIEWERS)
        .filter(|a| REVIEWERS.contains(a))
        .find(|a| maker(*a, None) != writer && installed(*a))
}

/// Where a checkout's peer review is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// The change is being read.
    Looking,
    /// The project's check runs on it.
    Checking,
    /// The reviewer is at work.
    Reviewing,
    /// This message, the reviewer's comments or a failed check, waits for
    /// the session to be at its prompt.
    Holding(String),
    /// The message is on its way.
    Sending,
    /// The session's move: it has the comments, or it asked you something,
    /// or the files are still being changed. Its next turn end goes on.
    Writing,
}

/// The peer review of one checkout, from a turn's end to its approval or
/// its handover to you.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    /// Names this step, so that an answer to an older one is dropped.
    id: u64,
    pub agent: AgentId,
    pub phase: Phase,
    /// The tree everything under review started from.
    from_tree: Option<String>,
    /// The tree the reviewer last commented on, and those comments.
    seen: Option<String>,
    comments: Vec<Comment>,
    /// The session's answers to those comments from turns whose check
    /// failed, which the reviewer has not read.
    answers: Vec<String>,
    /// The check whose failure is what the session is told, or was last.
    failed: Option<String>,
    /// The check that passed, and the tree it passed on.
    passed: Option<(String, String)>,
    /// How many times comments or a failed check have gone to the session.
    sent: u32,
    restarts: u32,
    change: Option<PeerChange>,
}

/// One run of a project's check, in its own folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckJob {
    pub id: u64,
    pub checkout: Checkout,
    /// The tree the check is of.
    pub tree: String,
    pub command: String,
}

/// How a check that ran ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub passed: bool,
    pub output: String,
}

/// What a peer review needs to know about a finished turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRequest {
    pub id: u64,
    pub checkout: Checkout,
    pub writer: AgentKind,
    pub session_id: String,
    pub from_tree: Option<String>,
    /// The tree the reviewer last saw.
    pub seen: Option<String>,
    /// The reviewer set in the settings.
    pub reviewer: Option<AgentKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PeerChange {
    pub from_tree: String,
    pub to_tree: String,
    pub files: Vec<FileDiff>,
    /// What changed since the reviewer last looked.
    pub since: Vec<FileDiff>,
    /// What the developer last asked for.
    pub request: String,
    /// The session's last message.
    pub reply: String,
    /// `None` when no agent of another provider is installed.
    pub reviewer: Option<AgentKind>,
}

/// One review: `prompt` for `reviewer`, in a copy of `tree`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerJob {
    pub id: u64,
    pub checkout: Checkout,
    pub tree: String,
    pub reviewer: AgentKind,
    pub prompt: String,
}

#[derive(Debug, Deserialize)]
struct Answer {
    verdict: Verdict,
    summary: String,
    comments: Vec<Raw>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Approve,
    Changes,
}

#[derive(Debug, Deserialize)]
struct Raw {
    path: PathBuf,
    line: i64,
    end_line: i64,
    body: String,
}

impl Raw {
    fn comment(self, round: u32) -> Comment {
        let line = |n: i64| u32::try_from(n).unwrap_or(1).max(1);
        Comment {
            line: line(self.line),
            end_line: line(self.end_line).max(line(self.line)),
            path: self.path,
            side: Side::New,
            body: self.body.trim().chars().take(BODY_MAX).collect(),
            round,
        }
    }
}

/// The reviewer's prompt: the request and the change, or after a round of
/// comments those, the session's `answer` and what changed since. `check`
/// is the command that passed on the change.
fn prompt(change: &PeerChange, earlier: &[Comment], answer: &str, check: Option<&str>) -> String {
    let mut p = format!("{PEER_PROMPT}\n");
    if let Some(command) = check {
        p.push_str(&format!(
            "## The project's check\n\nThis command passed on the change:\n\n{}\n",
            fenced(command, "")
        ));
    }
    if !change.request.is_empty() {
        p.push_str(&format!(
            "## What the developer asked for\n\n{}\n",
            fenced(&change.request, "")
        ));
    }
    if earlier.is_empty() {
        p.push_str(&format!(
            "## The change\n\n{}",
            fenced(&diff_text(&change.files, DIFF_CAP), "diff")
        ));
        return p;
    }
    p.push_str(&format!(
        "## Your comments on the version before\n\n{}\n",
        fenced(&comment_list(&[], earlier), "")
    ));
    p.push_str(&format!(
        "## The writer's answer\n\n{}\n",
        fenced(answer, "")
    ));
    p.push_str("## What changed since your comments\n\n");
    if change.since.is_empty() {
        p.push_str("Nothing.\n");
    } else {
        p.push_str(&fenced(&diff_text(&change.since, DIFF_CAP), "diff"));
    }
    p
}

/// The message that takes a reviewer's comments to the session.
fn message(reviewer: AgentKind, files: &[FileDiff], comments: &[Comment]) -> String {
    format!(
        "{MESSAGE_START} {} reviewed your changes. These comments are its own, not the \
         developer's. Fix each one that is right. If you disagree with one, leave the code as it \
         is and say why in your reply. Change nothing else.{}",
        reviewer.name(),
        comment_list(files, comments)
    )
}

/// The message that takes a failed check to the session, with the end of
/// what it printed.
fn failure_message(command: &str, output: &str) -> String {
    let output = visible_lines(plain_screen(output).trim()).join("\n");
    let skip = output.chars().count().saturating_sub(OUTPUT_MAX);
    let end: String = output.chars().skip(skip).collect();
    format!(
        "{MESSAGE_START} `{command}` fails on the files as they are now. Fix what your changes \
         broke. If it failed before them, leave it and say so in your reply. Change nothing \
         else. The end of its output:\n\n{}",
        fenced(&end, "")
    )
}

fn times(n: u32) -> String {
    match n {
        0 => "at the first look".into(),
        1 => "after 1 round".into(),
        n => format!("after {n} rounds"),
    }
}

fn comments_from(name: &str, n: usize) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} comment{s} from {name}")
}

/// The version number that `files` move the project to, when that is all
/// they change: the same step in a manifest and, where there is one, its
/// lock file, under the project's name. Anything not plainly the project's
/// own version is `None`.
fn version_only(files: &[FileDiff]) -> Option<String> {
    let named = |f: &FileDiff, names: &[&str]| {
        let name = file_path(f).file_name();
        names.iter().any(|n| name == Some(n.as_ref()))
    };
    if !files.iter().any(|f| named(f, &MANIFESTS)) {
        return None;
    }
    let mut step: Option<(&str, &str)> = None;
    // The packages whose version changes, by manifest and by lock file.
    let (mut own, mut locked) = (Vec::new(), Vec::new());
    for file in files {
        if file.status != FileStatus::Modified
            || file.binary
            || file.hunks.is_empty()
            || !(named(file, &MANIFESTS) || named(file, &LOCKS))
        {
            return None;
        }
        let lock = named(file, &LOCKS);
        let json = file_path(file).extension() == Some("json".as_ref());
        for hunk in &file.hunks {
            // The TOML table the lines are in, once one is in sight.
            let mut table = "";
            // The last name above, and whether it is on the line above.
            let mut name = None;
            let mut old = None;
            for line in &hunk.lines {
                match line {
                    DiffLine::Context { text, .. } => {
                        if old.is_some() {
                            return None;
                        }
                        if text.starts_with('[') {
                            table = text.trim_end();
                            name = None;
                        }
                        name = match (value_in(text, "name", json), name) {
                            (Some(n), _) => Some((n, true)),
                            (None, last) => last.map(|(n, _)| (n, false)),
                        };
                    }
                    DiffLine::Del { text, .. } => {
                        if old.is_some() || !(json || VERSIONED.contains(&table)) {
                            return None;
                        }
                        old = Some(version_in(text, json)?);
                        match name {
                            // A lock file has each package's name right
                            // above its version.
                            Some((n, true)) if lock => locked.push(n),
                            _ if lock => return None,
                            Some((n, _)) => own.push(n),
                            None => {}
                        }
                    }
                    DiffLine::Add { text, .. } => {
                        let pair = (old.take()?, version_in(text, json)?);
                        if *step.get_or_insert(pair) != pair {
                            return None;
                        }
                    }
                }
            }
            if old.is_some() {
                return None;
            }
        }
    }
    if !locked.iter().all(|n| own.contains(n)) {
        return None;
    }
    step.map(|(_, new)| new.to_string())
}

/// The files a project's version is written in, and those that repeat it.
const MANIFESTS: [&str; 3] = ["Cargo.toml", "pyproject.toml", "package.json"];
const LOCKS: [&str; 3] = ["Cargo.lock", "uv.lock", "package-lock.json"];
/// The TOML tables whose `version` is a package's own, and not that of
/// something it depends on.
const VERSIONED: [&str; 5] = [
    "[package]",
    "[workspace.package]",
    "[project]",
    "[tool.poetry]",
    "[[package]]",
];

/// The text in a line that only sets `key`.
fn value_in<'a>(line: &'a str, key: &str, json: bool) -> Option<&'a str> {
    let value = if json {
        let line = line.trim().strip_prefix('"')?.strip_prefix(key)?;
        let value = line.strip_prefix("\":")?.trim_start();
        value.strip_suffix(',').unwrap_or(value)
    } else {
        let value = line.strip_prefix(key)?.trim_start();
        value.strip_prefix('=')?.trim()
    };
    value.strip_prefix('"')?.strip_suffix('"')
}

/// The number in a line that only sets `version`.
fn version_in(line: &str, json: bool) -> Option<&str> {
    let number = value_in(line, "version", json)?;
    let plain = |c: char| c.is_ascii_alphanumeric() || ".-+".contains(c);
    (number.starts_with(|c: char| c.is_ascii_digit()) && number.chars().all(plain))
        .then_some(number)
}

impl App {
    /// `agent`'s turn ended in a checkout in peer mode.
    pub(crate) fn on_peer_turn_end(&mut self, checkout: &Checkout, agent: &Agent) -> Vec<Effect> {
        let round = self.rounds.get(&checkout.0).map(|r| r.tree.clone());
        let peer = self.peers.entry(checkout.0.clone()).or_insert(Peer {
            id: 0,
            agent: agent.id.clone(),
            phase: Phase::Looking,
            from_tree: None,
            seen: None,
            comments: Vec::new(),
            answers: Vec::new(),
            failed: None,
            passed: None,
            sent: 0,
            restarts: 0,
            change: None,
        });
        match peer.phase {
            // The turn that ended was started before the comments could be
            // sent: the session never saw them.
            Phase::Holding(_) if peer.failed.is_none() => {
                peer.seen = None;
                peer.comments.clear();
            }
            Phase::Sending => peer.sent += 1,
            _ => {}
        }
        peer.agent = agent.id.clone();
        peer.restarts = 0;
        if round.is_some() {
            peer.from_tree = round;
        }
        self.look(checkout, agent)
    }

    /// Asks for the change in `checkout` as it is now.
    fn look(&mut self, checkout: &Checkout, agent: &Agent) -> Vec<Effect> {
        self.next_card_id += 1;
        let Some(peer) = self.peers.get_mut(&checkout.0) else {
            return Vec::new();
        };
        peer.id = self.next_card_id;
        peer.phase = Phase::Looking;
        vec![Effect::ReadPeerChange(PeerRequest {
            id: peer.id,
            checkout: checkout.clone(),
            writer: agent.kind,
            session_id: agent.session_id.clone(),
            from_tree: peer.from_tree.clone(),
            seen: peer.seen.clone(),
            reviewer: self.config.peer_reviewer,
        })]
    }

    /// Whether files in `checkout` may be changing now: its writer or
    /// another session there is at work. That session's turn end starts
    /// the review again.
    fn being_written(&self, checkout: &Checkout, writer: &AgentId) -> bool {
        self.agents.iter().any(|a| {
            !a.waiting
                && (a.id == *writer
                    || (a.checkout.as_ref() == Some(checkout) && a.status == AgentStatus::Busy))
        })
    }

    pub(crate) fn on_peer_change(
        &mut self,
        id: u64,
        checkout: Checkout,
        result: Result<PeerChange, String>,
    ) -> Vec<Effect> {
        let Some(peer) = self
            .peers
            .get(&checkout.0)
            .filter(|p| p.id == id && p.phase == Phase::Looking)
        else {
            return Vec::new();
        };
        let writing = self.being_written(&checkout, &peer.agent);
        let change = match result {
            Ok(change) if !change.files.is_empty() => change,
            // Nothing to review.
            Ok(_) => {
                self.peers.remove(&checkout.0);
                return Vec::new();
            }
            Err(e) => {
                self.peers.remove(&checkout.0);
                self.set_status(e);
                return Vec::new();
            }
        };
        let peer = self.peers.get_mut(&checkout.0).expect("found above");
        peer.from_tree = Some(change.from_tree.clone());
        // You answer what the session asked first; the answer may change
        // the code.
        if writing || crate::question::asks(&change.reply) {
            peer.phase = Phase::Writing;
            return Vec::new();
        }
        let tree = change.to_tree.clone();
        peer.change = Some(change);
        let command = self.config.checks.get(&checkout.0);
        let Some(command) = command.filter(|c| {
            // Files that have passed it already are not checked again.
            peer.passed.as_ref() != Some(&(c.to_string(), tree.clone()))
        }) else {
            return self.start_review(&checkout);
        };
        peer.phase = Phase::Checking;
        let job = CheckJob {
            id,
            checkout: checkout.clone(),
            tree,
            command: command.clone(),
        };
        self.set_status(format!(
            "Running `{}` in {}",
            job.command,
            project_name(&checkout)
        ));
        vec![Effect::PeerCheck(job)]
    }

    /// How the project's check ended. `moved` when the files are no longer
    /// as they were when it started.
    pub(crate) fn on_peer_checked(
        &mut self,
        job: CheckJob,
        result: Result<Checked, String>,
        moved: bool,
    ) -> Vec<Effect> {
        let rounds = self.config.peer_rounds;
        let CheckJob {
            id,
            checkout,
            tree,
            command,
        } = job;
        let Some(peer) = self
            .peers
            .get(&checkout.0)
            .filter(|p| p.id == id && p.phase == Phase::Checking)
        else {
            return Vec::new();
        };
        let writer = self.agent(&peer.agent).cloned();
        if moved {
            return self.look_again(&checkout, writer.as_ref());
        }
        let peer = self.peers.get_mut(&checkout.0).expect("found above");
        let output = match result {
            Ok(Checked { passed: true, .. }) => {
                peer.passed = Some((command, tree));
                return self.start_review(&checkout);
            }
            Ok(Checked { output, .. }) => output,
            Err(e) => {
                let earlier = std::mem::take(&mut peer.comments);
                return self.hand_over(
                    &checkout,
                    earlier,
                    format!("Not peer reviewed: `{command}` did not run: {e}"),
                );
            }
        };
        if peer.sent >= rounds || writer.is_none() {
            let note = if writer.is_none() {
                format!("`{command}` fails, and the session is gone")
            } else {
                format!("`{command}` fails {}", times(peer.sent))
            };
            let earlier = std::mem::take(&mut peer.comments);
            return self.hand_over(&checkout, earlier, note);
        }
        if !peer.comments.is_empty()
            && let Some(change) = &peer.change
        {
            peer.answers.push(change.reply.clone());
        }
        peer.phase = Phase::Holding(failure_message(&command, &output));
        peer.failed = Some(command);
        Vec::new()
    }

    /// Hands the change that was read to the reviewer. A new version number
    /// alone gives it nothing to read, so that goes straight to you.
    fn start_review(&mut self, checkout: &Checkout) -> Vec<Effect> {
        let Some(peer) = self.peers.get_mut(&checkout.0) else {
            return Vec::new();
        };
        let Some(change) = &peer.change else {
            return Vec::new();
        };
        if peer.sent == 0
            && let Some(version) = version_only(&change.files)
        {
            let note = format!("Not peer reviewed: only the version changed, to {version}");
            let status = format!(
                "{}: only the version changed, not peer reviewed",
                project_name(checkout)
            );
            return self.settle(checkout, status, &note, |_| format!("**{note}.**"));
        }
        let Some(reviewer) = change.reviewer else {
            return self.hand_over(
                checkout,
                Vec::new(),
                "Not peer reviewed: no agent from another provider is installed".into(),
            );
        };
        let mut answers = peer.answers.clone();
        answers.push(change.reply.clone());
        let job = PeerJob {
            id: peer.id,
            checkout: checkout.clone(),
            tree: change.to_tree.clone(),
            reviewer,
            prompt: prompt(
                change,
                &peer.comments,
                &answers.join("\n\n"),
                peer.check_passed(),
            ),
        };
        peer.phase = Phase::Reviewing;
        self.set_status(format!(
            "{} is reviewing {}",
            reviewer.name(),
            project_name(checkout)
        ));
        vec![Effect::PeerReview(job)]
    }

    /// The files changed under a check or a review: starts again on them as
    /// they are now, and after `RESTARTS_MAX` times leaves them to you.
    fn look_again(&mut self, checkout: &Checkout, writer: Option<&Agent>) -> Vec<Effect> {
        let Some(peer) = self.peers.get_mut(&checkout.0) else {
            return Vec::new();
        };
        peer.restarts += 1;
        if peer.restarts <= RESTARTS_MAX
            && let Some(writer) = writer
        {
            return self.look(checkout, writer);
        }
        let (agent, from_tree) = (peer.agent.clone(), peer.from_tree.clone());
        self.peers.remove(&checkout.0);
        self.set_status(format!(
            "{} kept changing during its peer review: it is yours to review",
            project_name(checkout)
        ));
        vec![Effect::ComputeReview(ReviewRequest {
            checkout: checkout.clone(),
            agent,
            from_tree,
            full_branch: false,
            card: None,
            base_ref: None,
        })]
    }

    /// Stops each check whose files are being changed again: it would
    /// compete with the session, and its answer would be of no use.
    pub(crate) fn stop_checks(&mut self) -> Vec<Effect> {
        let checking = self
            .peers
            .iter()
            .filter(|(_, p)| p.phase == Phase::Checking);
        let stop: Vec<Checkout> = checking
            .map(|(dir, p)| (Checkout(dir.clone()), &p.agent))
            .filter(|(c, writer)| self.being_written(c, writer))
            .map(|(c, _)| c)
            .collect();
        for checkout in &stop {
            if let Some(peer) = self.peers.get_mut(&checkout.0) {
                peer.phase = Phase::Writing;
            }
        }
        stop.into_iter().map(Effect::StopPeerCheck).collect()
    }

    /// The reviewer's answer. `moved` when the files are no longer as it
    /// saw them.
    pub(crate) fn on_peer_reviewed(
        &mut self,
        id: u64,
        checkout: Checkout,
        result: Result<String, String>,
        moved: bool,
    ) -> Vec<Effect> {
        let rounds = self.config.peer_rounds;
        let Some(peer) = self
            .peers
            .get(&checkout.0)
            .filter(|p| p.id == id && p.phase == Phase::Reviewing)
        else {
            return Vec::new();
        };
        let writing = self.being_written(&checkout, &peer.agent);
        let writer = self.agent(&peer.agent).cloned();
        let peer = self.peers.get_mut(&checkout.0).expect("found above");
        if writing {
            peer.phase = Phase::Writing;
            return Vec::new();
        }
        if moved {
            return self.look_again(&checkout, writer.as_ref());
        }
        let Some((change, name)) = peer
            .change
            .as_ref()
            .and_then(|c| Some((c, c.reviewer?.name())))
        else {
            return Vec::new();
        };
        let answer = match result.and_then(|j| {
            serde_json::from_str::<Answer>(&j).map_err(|e| format!("its answer was not valid: {e}"))
        }) {
            Ok(a) => a,
            Err(e) => {
                let note = format!("{name} could not review this: {e}");
                let earlier = std::mem::take(&mut peer.comments);
                return self.hand_over(&checkout, earlier, note);
            }
        };
        if answer.verdict == Verdict::Approve {
            return self.peer_approved(&checkout, name, answer.summary.trim());
        }
        let comments: Vec<Comment> = answer
            .comments
            .into_iter()
            .map(|c| c.comment(peer.sent + 1))
            .filter(|c| !c.body.is_empty())
            .take(COMMENTS_MAX)
            .collect();
        if comments.is_empty() {
            let note = format!("{name} did not approve: {}", answer.summary.trim());
            return self.hand_over(&checkout, comments, note);
        }
        if peer.sent >= rounds || writer.is_none() {
            let note = if writer.is_none() {
                format!("{name} has comments, and the session is gone")
            } else {
                format!("{name} still has comments {}", times(peer.sent))
            };
            return self.hand_over(&checkout, comments, note);
        }
        let text = message(
            change.reviewer.unwrap_or_default(),
            &change.files,
            &comments,
        );
        peer.seen = Some(change.to_tree.clone());
        peer.comments = comments;
        peer.answers.clear();
        peer.failed = None;
        // Sent by `release_peers`, now or once the session is at its prompt.
        peer.phase = Phase::Holding(text);
        Vec::new()
    }

    /// Sends what is held for each session that is at its prompt.
    pub(crate) fn release_peers(&mut self) -> Vec<Effect> {
        let held: Vec<(PathBuf, AgentId)> = self
            .peers
            .iter()
            .filter(|(_, p)| matches!(p.phase, Phase::Holding(_)))
            .map(|(dir, p)| (dir.clone(), p.agent.clone()))
            .collect();
        let mut effects = Vec::new();
        for (dir, agent) in held {
            if self.agent(&agent).is_none() {
                effects.extend(self.peer_unsent(&Checkout(dir), "the session is gone"));
                continue;
            }
            if !self.at_prompt(&agent) {
                continue;
            }
            self.note_messaged(&agent);
            let peer = self.peers.get_mut(&dir).expect("listed above");
            let Phase::Holding(text) = std::mem::replace(&mut peer.phase, Phase::Sending) else {
                continue;
            };
            effects.push(Effect::Send {
                agent,
                text,
                card: Some(peer.id),
            });
        }
        effects
    }

    /// Whether send `id` was a reviewer's comments or a failed check, whose
    /// outcome is dealt with here.
    pub(crate) fn on_peer_sent(&mut self, id: u64, error: Option<&str>) -> Option<Vec<Effect>> {
        let (dir, peer) = self
            .peers
            .iter_mut()
            .find(|(_, p)| p.id == id && p.phase == Phase::Sending)?;
        let checkout = Checkout(dir.clone());
        if let Some(e) = error {
            return Some(self.peer_unsent(&checkout, e));
        }
        peer.sent += 1;
        peer.phase = Phase::Writing;
        let what = peer.message_name();
        self.set_status(format!("Sent {}: {what}", project_name(&checkout)));
        Some(Vec::new())
    }

    /// The message never reached the session: what it said is yours to send.
    fn peer_unsent(&mut self, checkout: &Checkout, why: &str) -> Vec<Effect> {
        let Some(peer) = self.peers.get_mut(&checkout.0) else {
            return Vec::new();
        };
        let comments = std::mem::take(&mut peer.comments);
        let note = match &peer.failed {
            Some(command) => format!("`{command}` fails, and the session was not told: {why}"),
            None => format!("These comments did not reach the session: {why}"),
        };
        self.hand_over(checkout, comments, note)
    }

    fn peer_approved(&mut self, checkout: &Checkout, name: &str, summary: &str) -> Vec<Effect> {
        let note = format!("{name} approved this: {summary}");
        let status = format!("{name} approved {}", project_name(checkout));
        self.settle(checkout, status, &note, |peer| {
            format!("**{name} approved this {}.** {summary}", times(peer.sent))
        })
    }

    /// Nothing is left to review: the change counts as reviewed, and the
    /// session's last message becomes a card with `heading` above it.
    fn settle(
        &mut self,
        checkout: &Checkout,
        status: String,
        note: &str,
        heading: impl FnOnce(&Peer) -> String,
    ) -> Vec<Effect> {
        // An older review of yours is still open here: it stays yours to
        // close, on the change as it is now.
        if self.review_open(checkout) {
            return self.hand_over(checkout, Vec::new(), note.to_string());
        }
        let Some((peer, change)) = self
            .peers
            .remove(&checkout.0)
            .and_then(|mut p| p.change.take().map(|c| (p, c)))
        else {
            return Vec::new();
        };
        let check = match &peer.passed {
            Some((command, tree)) if *tree == change.to_tree => format!(" `{command}` passed."),
            _ => String::new(),
        };
        let round = self.rounds.get(&checkout.0).map_or(0, |r| r.round) + 1;
        self.rounds.insert(
            checkout.0.clone(),
            LastRound {
                tree: change.to_tree,
                round,
                comments: Vec::new(),
            },
        );
        self.set_status(status);
        let text = format!("{}{check}\n\n{}", heading(&peer), change.reply);
        self.on_last_message(peer.agent, checkout.clone(), text, SystemTime::now())
    }

    fn review_open(&self, checkout: &Checkout) -> bool {
        self.queue
            .iter()
            .any(|c| c.checkout == *checkout && matches!(c.kind, CardKind::Review(_)))
    }

    /// Ends the peer review with a review card for you: the whole change,
    /// `comments` on their lines, and `note` saying why it is here.
    fn hand_over(
        &mut self,
        checkout: &Checkout,
        comments: Vec<Comment>,
        note: String,
    ) -> Vec<Effect> {
        let Some((peer, change)) = self
            .peers
            .remove(&checkout.0)
            .and_then(|mut p| p.change.take().map(|c| (p, c)))
        else {
            return Vec::new();
        };
        let first = change.files.first().map(|f| file_path(f).to_path_buf());
        let on_card = |path: &Path| change.files.iter().any(|f| file_path(f) == path);
        let placed: Vec<Comment> = comments
            .into_iter()
            .map(|c| {
                let name = change.reviewer.unwrap_or_default().name();
                if on_card(&c.path) {
                    let body = format!("{name}: {}", c.body);
                    return Comment { body, ..c };
                }
                // A file the change does not touch has no place on the card.
                Comment {
                    body: format!("{name}, on {}:{}: {}", c.path.display(), c.line, c.body),
                    path: first.clone().unwrap_or_default(),
                    line: 1,
                    end_line: 1,
                    ..c
                }
            })
            .collect();
        let effects = self.on_review_computed(
            ReviewRequest {
                checkout: checkout.clone(),
                agent: peer.agent,
                from_tree: Some(change.from_tree.clone()),
                full_branch: false,
                card: None,
                base_ref: None,
            },
            change.from_tree,
            change.to_tree,
            change.files,
            SystemTime::now(),
        );
        let sending = &self.sending;
        let card = self
            .queue
            .cards_mut()
            .find(|c| c.checkout == *checkout && matches!(c.kind, CardKind::Review(_)))
            .filter(|c| !sending.contains_key(&c.id));
        if let Some(card) = card
            && let CardKind::Review(rc) = &mut card.kind
        {
            let round = rc.round;
            rc.comments
                .extend(placed.into_iter().map(|c| Comment { round, ..c }));
            rc.note = Some(note);
        }
        effects
    }

    /// Whether `agent`'s finished turn is with a reviewer, so its last
    /// message is not yet yours to answer.
    pub(crate) fn peer_has(&self, agent: &AgentId) -> bool {
        self.peers
            .values()
            .any(|p| p.agent == *agent && p.phase != Phase::Writing)
    }

    /// What the peer review of `agent`'s work is doing, for its tab.
    pub fn peer_state(&self, agent: &AgentId) -> Option<String> {
        let peer = self
            .peers
            .values()
            .find(|p| p.agent == *agent && p.phase != Phase::Writing)?;
        match peer.phase {
            Phase::Checking => Some("running the check".into()),
            Phase::Reviewing => {
                let name = peer.change.as_ref()?.reviewer?.name();
                Some(format!("{name} reviewing"))
            }
            Phase::Holding(_) | Phase::Sending => Some(peer.message_name()),
            Phase::Looking | Phase::Writing => None,
        }
    }

    /// Drops the peer review of a checkout that is in another mode now.
    pub(crate) fn leave_peer_mode(&mut self, checkout: &Checkout) -> Vec<Effect> {
        if self.config.mode_for(checkout) == Mode::Peer {
            return Vec::new();
        }
        match self.peers.remove(&checkout.0) {
            Some(p) if p.phase == Phase::Checking => {
                vec![Effect::StopPeerCheck(checkout.clone())]
            }
            _ => Vec::new(),
        }
    }

    /// `:check`: sets the command that peer mode runs in the project in
    /// front of you, `off` removes it, and nothing says what it is.
    pub(crate) fn set_check(&mut self, command: &str) -> Vec<Effect> {
        let checkout = match self.queue.current() {
            Some(c) => Some(c.checkout.clone()),
            None => self.picked_agent().and_then(|a| a.checkout.clone()),
        };
        let Some(checkout) = checkout else {
            self.set_status("No project to set a check for");
            return Vec::new();
        };
        let name = project_name(&checkout);
        if command.is_empty() {
            self.set_status(match self.config.checks.get(&checkout.0) {
                Some(c) => format!("{name}: peer mode runs `{c}`. :check off removes it"),
                None => format!("{name} has no check. :check and a command sets one"),
            });
            return Vec::new();
        }
        if command == "off" {
            self.config.checks.remove(&checkout.0);
            self.set_status(format!("{name}: no check"));
            return vec![Effect::SaveConfig];
        }
        let when = if self.config.mode_for(&checkout) == Mode::Peer {
            "runs when a turn ends"
        } else {
            "runs once the project is in peer mode (M)"
        };
        self.set_status(format!("{name}: `{command}` {when}"));
        self.config
            .checks
            .insert(checkout.0.clone(), command.to_string());
        vec![Effect::SaveConfig]
    }
}

impl Peer {
    /// What the message held or sent is, in a few words.
    fn message_name(&self) -> String {
        if self.failed.is_some() {
            return "check failed".into();
        }
        let reviewer = self.change.as_ref().and_then(|c| c.reviewer);
        comments_from(reviewer.unwrap_or_default().name(), self.comments.len())
    }

    /// The check that passed on the change as it is now.
    fn check_passed(&self) -> Option<&str> {
        let (command, tree) = self.passed.as_ref()?;
        (*tree == self.change.as_ref()?.to_tree).then_some(command)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::app::Msg;
    use crate::app::tests::{agent, app, key};
    use crate::model::ReviewCard;
    use crate::review::tests::fixture_card;

    const DIR: &str = "/w/web";

    fn dir() -> Checkout {
        Checkout(DIR.into())
    }

    /// One session in peer mode that just ended a turn, and the request
    /// that made.
    fn turn_ended() -> (App, PeerRequest) {
        let mut a = app();
        a.config.set_mode(&dir(), Mode::Peer);
        a.update(Msg::Agents(vec![agent("%1", 1, "web", DIR, false)]));
        let req = end_turn(&mut a);
        (a, req)
    }

    fn work(a: &mut App) {
        a.update(Msg::Agents(vec![agent("%1", 1, "web", DIR, false)]));
    }

    fn end_turn(a: &mut App) -> PeerRequest {
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "web", DIR, true)]));
        read_request(&effects).expect("the change is read")
    }

    fn read_request(effects: &[Effect]) -> Option<PeerRequest> {
        effects.iter().find_map(|e| match e {
            Effect::ReadPeerChange(r) => Some(r.clone()),
            _ => None,
        })
    }

    fn change(to: &str) -> PeerChange {
        PeerChange {
            from_tree: "base".into(),
            to_tree: to.into(),
            files: fixture_card(1).files,
            since: Vec::new(),
            request: "Add a cache".into(),
            reply: "Added it.".into(),
            reviewer: Some(AgentKind::Codex),
        }
    }

    fn changed(a: &mut App, id: u64, change: PeerChange) -> Option<PeerJob> {
        a.update(Msg::PeerChange {
            id,
            checkout: dir(),
            result: Ok(change),
        })
        .into_iter()
        .find_map(|e| match e {
            Effect::PeerReview(j) => Some(j),
            _ => None,
        })
    }

    fn answered(a: &mut App, id: u64, json: &str, moved: bool) -> Vec<Effect> {
        a.update(Msg::PeerReviewed {
            id,
            checkout: dir(),
            result: Ok(json.into()),
            moved,
        })
    }

    fn file() -> PathBuf {
        file_path(&fixture_card(1).files[0]).to_path_buf()
    }

    fn comments() -> String {
        serde_json::json!({
            "verdict": "changes",
            "summary": "One bug.",
            "comments": [{"path": file(), "line": 1, "end_line": 1, "body": "This leaks."}],
        })
        .to_string()
    }

    const APPROVED: &str = r#"{"verdict":"approve","summary":"Looks right.","comments":[]}"#;

    fn sent(effects: &[Effect]) -> Option<(u64, String)> {
        effects.iter().find_map(|e| match e {
            Effect::Send {
                text,
                card: Some(id),
                ..
            } => Some((*id, text.clone())),
            _ => None,
        })
    }

    fn review(a: &App) -> Option<&ReviewCard> {
        a.queue.iter().find_map(|c| match &c.kind {
            CardKind::Review(rc) => Some(rc),
            _ => None,
        })
    }

    #[test]
    fn comments_go_to_the_session_and_its_fix_is_reviewed_again() {
        let (mut a, req) = turn_ended();
        assert_eq!((req.from_tree.clone(), req.seen.clone()), (None, None));
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        assert_eq!((job.reviewer, job.tree.as_str()), (AgentKind::Codex, "t1"));
        assert!(job.prompt.contains("Add a cache"), "{}", job.prompt);
        let web = a.agents[0].id.clone();
        assert_eq!(a.peer_state(&web).unwrap(), "Codex reviewing");

        let (id, text) = sent(&answered(&mut a, job.id, &comments(), false)).unwrap();
        assert!(text.starts_with(MESSAGE_START), "{text}");
        assert!(
            text.contains(&format!("{}:1", file().display())) && text.contains("This leaks."),
            "{text}"
        );
        a.update(Msg::SendDone { card: id });
        assert!(a.queue.is_empty(), "nothing needs you yet");

        work(&mut a);
        let req = end_turn(&mut a);
        assert_eq!(req.from_tree.as_deref(), Some("base"));
        assert_eq!(req.seen.as_deref(), Some("t1"));
        let job = changed(&mut a, req.id, change("t2")).unwrap();
        assert!(job.prompt.contains("This leaks."), "its own comments");
        assert!(job.prompt.contains("Added it."), "the session's answer");
        answered(&mut a, job.id, APPROVED, false);

        // One card: the approval with the session's last message.
        assert_eq!(a.queue.len(), 1);
        let q = a.question_of(&web).unwrap();
        assert!(
            q.text
                .starts_with("**Codex approved this after 1 round.** Looks right.\n"),
            "{}",
            q.text
        );
        assert!(q.text.ends_with("Added it."), "{}", q.text);
        // The next turn is reviewed from here.
        assert_eq!(a.rounds[&dir().0].tree, "t2");
        work(&mut a);
        let req = end_turn(&mut a);
        assert_eq!((req.from_tree.as_deref(), req.seen), (Some("t2"), None));
    }

    /// `git diff` of one line of `path` changed, under `above`.
    fn line_changed(path: &str, above: &str, old: &str, new: &str) -> Vec<FileDiff> {
        let n = above.lines().count() + 2;
        let above: String = above.lines().map(|l| format!(" {l}\n")).collect();
        let diff = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n\
             @@ -1,{n} +1,{n} @@\n{above}-{old}\n+{new}\n dependencies = [\n"
        );
        crate::git::diff::parse_unified(diff.as_bytes())
    }

    fn cargo(old: &str, new: &str) -> Vec<FileDiff> {
        let line = |v: &str| format!("version = \"{v}\"");
        let mut files = line_changed(
            "Cargo.toml",
            "[package]\nname = \"aq\"",
            &line(old),
            &line(new),
        );
        files.extend(line_changed(
            "Cargo.lock",
            "[[package]]\nname = \"aq\"",
            &line(old),
            &line(new),
        ));
        files
    }

    #[test]
    fn a_new_version_number_alone_is_not_sent_to_the_reviewer() {
        let (mut a, req) = turn_ended();
        let bump = PeerChange {
            files: cargo("0.1.35", "0.1.36"),
            ..change("t1")
        };
        assert_eq!(changed(&mut a, req.id, bump), None);
        let web = a.agents[0].id.clone();
        assert_eq!(
            a.question_of(&web).unwrap().text,
            "**Not peer reviewed: only the version changed, to 0.1.36.**\n\nAdded it."
        );
        assert_eq!(a.peer_state(&web), None);
        // The next turn is reviewed from here.
        assert_eq!(a.rounds[&dir().0].tree, "t1");
    }

    #[test]
    fn a_version_change_is_still_checked() {
        let (mut a, req) = with_check();
        let bump = PeerChange {
            files: cargo("0.1.35", "0.1.36"),
            ..change("t1")
        };
        let job = checking(&mut a, req.id, bump).unwrap();
        assert_eq!(review_job(checked(&mut a, &job, true, "")), None);
        let web = a.agents[0].id.clone();
        let text = &a.question_of(&web).unwrap().text;
        assert!(text.contains("to 0.1.36.** `make test` passed."), "{text}");
    }

    #[test]
    fn only_the_projects_own_version_counts_as_a_version_change() {
        let new = |files: &[FileDiff]| super::version_only(files);
        assert_eq!(new(&cargo("0.1.9", "0.2.0-rc.1")).unwrap(), "0.2.0-rc.1");
        let json = |v: &str| format!("  \"version\": \"{v}\",");
        let package = line_changed("web/package.json", "{", &json("1.0.0"), &json("1.0.1"));
        assert_eq!(new(&package).unwrap(), "1.0.1");

        let (old, bumped) = ("version = \"1.0\"", "version = \"2.0\"");
        for (path, above, from, to) in [
            // A dependency's version, and a table out of sight.
            ("Cargo.toml", "[dependencies.serde]", old, bumped),
            ("Cargo.toml", "name = \"aq\"", old, bumped),
            // A lock file on its own moves a dependency.
            ("Cargo.lock", "[[package]]", old, bumped),
            // Another line, another file, and more than a number.
            (
                "Cargo.toml",
                "[package]",
                "edition = \"2021\"",
                "edition = \"2024\"",
            ),
            ("src/main.rs", "[package]", old, bumped),
            (
                "Cargo.toml",
                "[package]",
                old,
                "version = { workspace = true }",
            ),
        ] {
            assert_eq!(
                new(&line_changed(path, above, from, to)),
                None,
                "{path} {above}"
            );
        }
        // A dependency in the lock file that moves by the same step.
        let mut both = cargo("0.1.35", "0.1.36");
        both.extend(line_changed(
            "Cargo.lock",
            "[[package]]\nname = \"helper\"",
            "version = \"0.1.35\"",
            "version = \"0.1.36\"",
        ));
        assert_eq!(new(&both), None);
        let npm = |above: &str| {
            let mut files = line_changed(
                "package.json",
                "{\n  \"name\": \"web\",",
                &json("1.0.0"),
                &json("1.0.1"),
            );
            files.extend(line_changed(
                "package-lock.json",
                above,
                &json("1.0.0"),
                &json("1.0.1"),
            ));
            files
        };
        assert_eq!(new(&npm("{\n  \"name\": \"web\",")).unwrap(), "1.0.1");
        let dependency = "  \"name\": \"web\",\n  \"node_modules/helper\": {";
        assert_eq!(new(&npm(dependency)), None);
        // Two different steps, or code beside the version.
        let mut two = cargo("0.1.35", "0.1.36");
        two.extend(cargo("1.0.0", "1.0.1"));
        assert_eq!(new(&two), None);
        let mut code = cargo("0.1.35", "0.1.36");
        code.extend(fixture_card(1).files);
        assert_eq!(new(&code), None);
        assert_eq!(new(&[]), None);
    }

    #[test]
    fn comments_left_after_the_last_round_come_to_you_on_their_lines() {
        let (mut a, req) = turn_ended();
        a.config.peer_rounds = 1;
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        let (id, _) = sent(&answered(&mut a, job.id, &comments(), false)).unwrap();
        a.update(Msg::SendDone { card: id });
        work(&mut a);
        let req = end_turn(&mut a);
        let job = changed(&mut a, req.id, change("t2")).unwrap();
        let effects = answered(&mut a, job.id, &comments(), false);
        assert_eq!(sent(&effects), None);
        let rc = review(&a).unwrap();
        assert_eq!((rc.from_tree.as_str(), rc.to_tree.as_str()), ("base", "t2"));
        assert_eq!(
            rc.note.as_deref(),
            Some("Codex still has comments after 1 round")
        );
        let c = rc.current_comments().next().unwrap();
        assert_eq!((&c.path, c.body.as_str()), (&file(), "Codex: This leaks."));
        assert!(a.peers.is_empty());
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(screen.contains("Codex still has comments"), "{screen}");
    }

    #[test]
    fn a_review_of_files_that_changed_is_thrown_away() {
        let (mut a, req) = turn_ended();
        let mut req = req;
        for n in 0..=RESTARTS_MAX {
            let job = changed(&mut a, req.id, change("t1")).unwrap();
            let effects = answered(&mut a, job.id, &comments(), true);
            assert_eq!(sent(&effects), None, "never sent");
            // It starts again on the new files, then gives up.
            match read_request(&effects) {
                Some(next) => req = next,
                None => {
                    assert_eq!(n, RESTARTS_MAX);
                    assert!(matches!(effects[0], Effect::ComputeReview(_)));
                }
            }
        }
        assert!(a.peers.is_empty());
    }

    #[test]
    fn an_answer_that_comes_while_the_session_works_is_dropped() {
        let (mut a, req) = turn_ended();
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        work(&mut a);
        assert_eq!(sent(&answered(&mut a, job.id, &comments(), false)), None);
        assert!(a.queue.is_empty());
        // The turn's end starts afresh; the old answer again does nothing.
        let next = end_turn(&mut a);
        assert_eq!(next.seen, None);
        assert!(changed(&mut a, next.id, change("t2")).is_some());
        assert_eq!(sent(&answered(&mut a, job.id, &comments(), false)), None);
        assert!(a.peer_has(&a.agents[0].id));
    }

    #[test]
    fn another_session_at_work_in_the_checkout_holds_the_review() {
        let (mut a, req) = turn_ended();
        a.update(Msg::Agents(vec![
            agent("%1", 1, "web", DIR, true),
            agent("%2", 2, "web2", DIR, false),
        ]));
        assert_eq!(changed(&mut a, req.id, change("t1")), None);
        // Its turn end looks at the change again.
        let effects = a.update(Msg::Agents(vec![
            agent("%1", 1, "web", DIR, true),
            agent("%2", 2, "web2", DIR, true),
        ]));
        let req = read_request(&effects).unwrap();
        assert!(changed(&mut a, req.id, change("t2")).is_some());
    }

    #[test]
    fn a_question_is_yours_before_the_review() {
        let (mut a, req) = turn_ended();
        let asked = PeerChange {
            reply: "Should the cache be per user?".into(),
            ..change("t1")
        };
        assert_eq!(changed(&mut a, req.id, asked), None);
        let web = a.agents[0].id.clone();
        let last = |text: &str| Msg::LastMessage {
            agent: web.clone(),
            checkout: dir(),
            text: text.into(),
            at: SystemTime::now(),
        };
        a.update(last("Should the cache be per user?"));
        assert!(a.question_of(&web).is_some());
        // One that asks nothing stays quiet while the reviewer has it.
        let (mut a, req) = turn_ended();
        assert!(changed(&mut a, req.id, change("t1")).is_some());
        a.update(last("Added it."));
        assert!(a.queue.is_empty());
    }

    #[test]
    fn comments_that_cannot_be_sent_or_made_become_your_review() {
        let (mut a, req) = turn_ended();
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        let (id, _) = sent(&answered(&mut a, job.id, &comments(), false)).unwrap();
        a.update(Msg::SendFailed {
            card: id,
            error: "agent gone".into(),
        });
        let rc = review(&a).unwrap();
        assert_eq!(rc.current_comments().count(), 1);
        assert!(rc.note.as_ref().unwrap().contains("agent gone"));

        let (mut a, req) = turn_ended();
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        a.update(Msg::PeerReviewed {
            id: job.id,
            checkout: dir(),
            result: Err("codex failed: not logged in".into()),
            moved: false,
        });
        let note = review(&a).unwrap().note.clone().unwrap();
        assert!(note.contains("not logged in"), "{note}");

        let (mut a, req) = turn_ended();
        let alone = PeerChange {
            reviewer: None,
            ..change("t1")
        };
        assert_eq!(changed(&mut a, req.id, alone), None);
        let note = review(&a).unwrap().note.clone().unwrap();
        assert!(note.contains("another provider"), "{note}");
    }

    #[test]
    fn a_comment_on_a_file_outside_the_change_is_kept() {
        let (mut a, req) = turn_ended();
        a.config.peer_rounds = 0;
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        let json = comments().replace(&file().display().to_string(), "other.rs");
        answered(&mut a, job.id, &json, false);
        let c = review(&a).unwrap().current_comments().next().unwrap();
        assert_eq!(c.path, file());
        assert_eq!(c.body, "Codex, on other.rs:1: This leaks.");
    }

    /// Gives the change and returns the check that starts.
    fn checking(a: &mut App, id: u64, change: PeerChange) -> Option<CheckJob> {
        let effects = a.update(Msg::PeerChange {
            id,
            checkout: dir(),
            result: Ok(change),
        });
        assert!(!effects.iter().any(|e| matches!(e, Effect::PeerReview(_))));
        effects.into_iter().find_map(|e| match e {
            Effect::PeerCheck(j) => Some(j),
            _ => None,
        })
    }

    fn checked(a: &mut App, job: &CheckJob, passed: bool, output: &str) -> Vec<Effect> {
        a.update(Msg::PeerChecked {
            job: job.clone(),
            result: Ok(Checked {
                passed,
                output: output.into(),
            }),
            moved: false,
        })
    }

    fn review_job(effects: Vec<Effect>) -> Option<PeerJob> {
        effects.into_iter().find_map(|e| match e {
            Effect::PeerReview(j) => Some(j),
            _ => None,
        })
    }

    fn with_check() -> (App, PeerRequest) {
        let (mut a, req) = turn_ended();
        a.config.checks.insert(dir().0, "make test".into());
        (a, req)
    }

    #[test]
    fn a_failed_check_goes_to_the_session_and_only_a_passed_one_to_the_reviewer() {
        let (mut a, req) = with_check();
        let web = a.agents[0].id.clone();
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        assert_eq!(
            (job.command.as_str(), job.tree.as_str()),
            ("make test", "t1")
        );
        assert_eq!(a.peer_state(&web).unwrap(), "running the check");
        assert!(a.peer_has(&web), "its last message is not yours yet");

        let out = format!("{}\u{1b}[31mFAILED\u{1b}[0m cache", "x".repeat(OUTPUT_MAX));
        let effects = checked(&mut a, &job, false, &out);
        let (id, text) = sent(&effects).unwrap();
        assert_eq!(review_job(effects), None);
        assert!(text.starts_with(MESSAGE_START), "{text}");
        assert!(text.contains("`make test` fails"), "{text}");
        assert!(text.contains("xFAILED cache"), "the end, without colours");
        assert!(text.chars().count() < OUTPUT_MAX + 500, "cut");
        assert_eq!(a.peer_state(&web).unwrap(), "check failed");
        a.update(Msg::SendDone { card: id });

        work(&mut a);
        let req = end_turn(&mut a);
        let job = checking(&mut a, req.id, change("t2")).unwrap();
        let review = review_job(checked(&mut a, &job, true, "")).unwrap();
        assert!(review.prompt.contains("make test"), "{}", review.prompt);
        answered(&mut a, review.id, APPROVED, false);
        let text = &a.question_of(&web).unwrap().text;
        assert!(
            text.starts_with(
                "**Codex approved this after 1 round.** Looks right. `make test` passed.\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn the_reviewer_reads_every_answer_since_its_comments() {
        let (mut a, req) = with_check();
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        let review = review_job(checked(&mut a, &job, true, "")).unwrap();
        let (id, _) = sent(&answered(&mut a, review.id, &comments(), false)).unwrap();
        a.update(Msg::SendDone { card: id });
        // The session's fix breaks the check, then it mends that.
        work(&mut a);
        let req = end_turn(&mut a);
        let disagreed = PeerChange {
            reply: "It cannot leak, because it is dropped.".into(),
            ..change("t2")
        };
        let job = checking(&mut a, req.id, disagreed).unwrap();
        let (id, _) = sent(&checked(&mut a, &job, false, "boom")).unwrap();
        a.update(Msg::SendDone { card: id });
        work(&mut a);
        let req = end_turn(&mut a);
        assert_eq!(req.seen.as_deref(), Some("t1"), "what the reviewer saw");
        let mended = PeerChange {
            reply: "The test passes now.".into(),
            ..change("t3")
        };
        let job = checking(&mut a, req.id, mended).unwrap();
        let review = review_job(checked(&mut a, &job, true, "")).unwrap();
        for part in ["This leaks.", "It cannot leak", "The test passes now."] {
            assert!(review.prompt.contains(part), "{part}: {}", review.prompt);
        }
    }

    #[test]
    fn a_check_that_keeps_failing_or_cannot_run_comes_to_you() {
        let (mut a, req) = with_check();
        a.config.peer_rounds = 1;
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        let (id, _) = sent(&checked(&mut a, &job, false, "boom")).unwrap();
        a.update(Msg::SendDone { card: id });
        work(&mut a);
        let req = end_turn(&mut a);
        let job = checking(&mut a, req.id, change("t2")).unwrap();
        assert_eq!(sent(&checked(&mut a, &job, false, "boom")), None);
        let note = review(&a).unwrap().note.clone().unwrap();
        assert_eq!(note, "`make test` fails after 1 round");
        assert!(a.peers.is_empty());

        let (mut a, req) = with_check();
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        let effects = a.update(Msg::PeerChecked {
            job,
            result: Err("sh: make: not found".into()),
            moved: false,
        });
        assert_eq!(sent(&effects), None, "not the session's fault");
        let note = review(&a).unwrap().note.clone().unwrap();
        assert!(note.contains("make: not found"), "{note}");
    }

    #[test]
    fn a_check_stops_when_its_files_are_written_again() {
        let (mut a, req) = with_check();
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "web", DIR, false)]));
        assert!(effects.contains(&Effect::StopPeerCheck(dir())));
        // What the stopped check gives is dropped.
        let effects = checked(&mut a, &job, false, "killed");
        assert_eq!((sent(&effects), review(&a)), (None, None));
        let req = end_turn(&mut a);
        // Files that changed while it ran are checked afresh.
        let job = checking(&mut a, req.id, change("t2")).unwrap();
        let effects = a.update(Msg::PeerChecked {
            job,
            result: Ok(Checked {
                passed: true,
                output: String::new(),
            }),
            moved: true,
        });
        assert!(read_request(&effects).is_some());
        assert_eq!(review_job(effects), None);
    }

    #[test]
    fn files_that_passed_are_not_checked_again() {
        let (mut a, req) = with_check();
        let job = checking(&mut a, req.id, change("t1")).unwrap();
        let review = review_job(checked(&mut a, &job, true, "")).unwrap();
        let (id, _) = sent(&answered(&mut a, review.id, &comments(), false)).unwrap();
        a.update(Msg::SendDone { card: id });
        // The session disagrees and changes nothing.
        work(&mut a);
        let req = end_turn(&mut a);
        assert!(changed(&mut a, req.id, change("t1")).is_some());
    }

    #[test]
    fn the_check_command_sets_shows_and_removes_a_projects_check() {
        let (mut a, _) = turn_ended();
        a.picked = Some(a.agents[0].id.clone());
        let run = |a: &mut App, typed: &str| {
            a.update(key(':'));
            for c in typed.chars() {
                a.update(key(c));
            }
            let enter = crossterm::event::KeyCode::Enter.into();
            a.update(Msg::Key(enter, std::time::Instant::now()))
        };
        assert_eq!(run(&mut a, "check cargo test -q"), [Effect::SaveConfig]);
        assert_eq!(a.config.checks[&dir().0], "cargo test -q");
        assert_eq!(run(&mut a, "check"), []);
        let status = |a: &App| crate::ui::tests::render(a, 120, 30);
        assert!(status(&a).contains("cargo test -q"), "{}", status(&a));
        assert_eq!(run(&mut a, "check off"), [Effect::SaveConfig]);
        assert!(a.config.checks.is_empty());
    }

    #[test]
    fn leaving_peer_mode_drops_the_review() {
        let (mut a, req) = turn_ended();
        let job = changed(&mut a, req.id, change("t1")).unwrap();
        a.picked = Some(a.agents[0].id.clone());
        a.update(key('M'));
        assert_eq!(a.config.mode_for(&dir()), Mode::Vibe);
        assert_eq!(sent(&answered(&mut a, job.id, &comments(), false)), None);
        assert!(a.queue.is_empty());
    }

    #[test]
    fn the_reviewer_is_never_of_the_writers_provider() {
        use AgentKind::{Claude, Codex, Pi};
        let all = |_| true;
        assert_eq!(pick_reviewer(Maker::Anthropic, None, all), Some(Codex));
        assert_eq!(pick_reviewer(Maker::OpenAi, None, all), Some(Claude));
        assert_eq!(
            pick_reviewer(Maker::Google, Some(Codex), all),
            Some(Codex),
            "the one set"
        );
        assert_eq!(
            pick_reviewer(Maker::OpenAi, Some(Codex), all),
            Some(Claude),
            "the one set is the writer's own"
        );
        assert_eq!(pick_reviewer(Maker::Anthropic, None, |a| a == Claude), None);
        let pi = |p: &str, m: &str| maker(Pi, Some(&(p.into(), m.into())));
        assert_eq!(pi("openrouter", "anthropic/claude-x"), Maker::Anthropic);
        assert_eq!(pi("openai-codex", "o9"), Maker::OpenAi);
        assert_eq!(pi("google", "gemini-x"), Maker::Google);
        assert_eq!(pi("local", "qwen"), Maker::Other);
    }
}
