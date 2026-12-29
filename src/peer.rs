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

use crate::agents::{Agent, AgentStatus};
use crate::app::{App, Effect, ReviewRequest, project_name};
use crate::git::FileDiff;
use crate::llm::PEER_PROMPT;
use crate::model::{AgentId, AgentKind, CardKind, Checkout, Mode};
use crate::quiz::{DIFF_CAP, diff_text, fenced};
use crate::review::{Comment, LastRound, Side, comment_list, file_path};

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
    /// The reviewer is at work.
    Reviewing,
    /// This message, the reviewer's comments, waits for the session to be
    /// at its prompt.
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
    /// How many times comments have gone to the session.
    sent: u32,
    restarts: u32,
    change: Option<PeerChange>,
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
/// comments those, the session's answer and what changed since.
fn prompt(change: &PeerChange, earlier: &[Comment]) -> String {
    let mut p = format!("{PEER_PROMPT}\n");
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
        fenced(&change.reply, "")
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

fn times(n: u32) -> String {
    match n {
        0 => "at the first look".into(),
        1 => "after 1 round of comments".into(),
        n => format!("after {n} rounds of comments"),
    }
}

fn comments_from(name: &str, n: usize) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} comment{s} from {name}")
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
            sent: 0,
            restarts: 0,
            change: None,
        });
        match peer.phase {
            // The turn that ended was started before the comments could be
            // sent: the session never saw them.
            Phase::Holding(_) => {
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
        let Some(reviewer) = change.reviewer else {
            peer.change = Some(change);
            return self.hand_over(
                &checkout,
                Vec::new(),
                "Not peer reviewed: no agent from another provider is installed".into(),
            );
        };
        let job = PeerJob {
            id,
            checkout: checkout.clone(),
            tree: change.to_tree.clone(),
            reviewer,
            prompt: prompt(&change, &peer.comments),
        };
        peer.phase = Phase::Reviewing;
        peer.change = Some(change);
        self.set_status(format!(
            "{} is reviewing {}",
            reviewer.name(),
            project_name(&checkout)
        ));
        vec![Effect::PeerReview(job)]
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
            peer.restarts += 1;
            if peer.restarts <= RESTARTS_MAX
                && let Some(writer) = writer
            {
                return self.look(&checkout, &writer);
            }
            let (agent, from_tree) = (peer.agent.clone(), peer.from_tree.clone());
            self.peers.remove(&checkout.0);
            self.set_status(format!(
                "{} kept changing during its peer review: it is yours to review",
                project_name(&checkout)
            ));
            return vec![Effect::ComputeReview(ReviewRequest {
                checkout,
                agent,
                from_tree,
                full_branch: false,
                card: None,
                base_ref: None,
            })];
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
        // Sent by `release_peers`, now or once the session is at its prompt.
        peer.phase = Phase::Holding(text);
        Vec::new()
    }

    /// Sends the comments held for each session that is at its prompt.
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

    /// Whether send `id` was a reviewer's comments, whose outcome is dealt
    /// with here.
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
        let name = peer.change.as_ref().and_then(|c| c.reviewer);
        let what = comments_from(name.unwrap_or_default().name(), peer.comments.len());
        self.set_status(format!("Sent {}: {what}", project_name(&checkout)));
        Some(Vec::new())
    }

    /// The comments never reached the session: they are yours to send.
    fn peer_unsent(&mut self, checkout: &Checkout, why: &str) -> Vec<Effect> {
        let Some(peer) = self.peers.get_mut(&checkout.0) else {
            return Vec::new();
        };
        let comments = std::mem::take(&mut peer.comments);
        self.hand_over(
            checkout,
            comments,
            format!("These comments did not reach the session: {why}"),
        )
    }

    /// The reviewer approved: the change counts as reviewed, and the
    /// session's last message becomes a card that says so.
    fn peer_approved(&mut self, checkout: &Checkout, name: &str, summary: &str) -> Vec<Effect> {
        // An older review of yours is still open here: it stays yours to
        // close, on the change as it is now.
        if self.review_open(checkout) {
            return self.hand_over(
                checkout,
                Vec::new(),
                format!("{name} approved this: {summary}"),
            );
        }
        let Some((peer, change)) = self
            .peers
            .remove(&checkout.0)
            .and_then(|mut p| p.change.take().map(|c| (p, c)))
        else {
            return Vec::new();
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
        self.set_status(format!("{name} approved {}", project_name(checkout)));
        let text = format!(
            "**{name} approved this {}.** {summary}\n\n{}",
            times(peer.sent),
            change.reply
        );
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
        let name = peer.change.as_ref()?.reviewer?.name();
        match peer.phase {
            Phase::Reviewing => Some(format!("{name} reviewing")),
            Phase::Holding(_) | Phase::Sending => Some(comments_from(name, peer.comments.len())),
            Phase::Looking | Phase::Writing => None,
        }
    }

    /// Drops the peer review of a checkout that is in another mode now.
    pub(crate) fn leave_peer_mode(&mut self, checkout: &Checkout) {
        if self.config.mode_for(checkout) != Mode::Peer {
            self.peers.remove(&checkout.0);
        }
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
                .starts_with("**Codex approved this after 1 round of comments.** Looks right."),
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
            Some("Codex still has comments after 1 round of comments")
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
