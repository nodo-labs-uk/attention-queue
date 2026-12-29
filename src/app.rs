use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::agents::{Agent, AgentStatus, InputBox};
use crate::config::Config;
use crate::flag::Verdict;
use crate::flag::candidate::Action;
use crate::flag::facts::{Facts, Me};
use crate::git::{FileDiff, GrepHit};
use crate::ipc::{HookReply, HookRequest};
use crate::llm::{LlmEvent, LlmJob};
use crate::model::{AgentId, AgentKind, Card, CardKind, Checkout, Mode};
use crate::new_session::DirListing;
pub use crate::new_session::NewSessionDraft;
use crate::permission::{DenyDraft, PermissionRequest};
use crate::queue::Queue;
use crate::quiz::{AnswerDraft, CodeRequest, Snippet};
use crate::review::{self, APPROVE_MESSAGE, Comment, LastRound, ReviewCard, Target};
use crate::shell::{Shell, Snapshot, SnapshotRequest};
use crate::step::{PendingEdit, ReasonDraft, SearchList, Steps};
use crate::theme::Theme;
use crate::transcript::Said;
use crate::ui::input::{InputEvent, TextInput};

/// What the left mouse button did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind {
    Down,
    Drag,
    Up,
}

/// A mouse selection, from the cell where it started to where it is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selection {
    pub from: (u16, u16),
    pub to: (u16, u16),
    /// What each end grows to on screen, as in a terminal.
    pub unit: Unit,
}

/// What a selection's ends take in: set by clicking once, twice or three
/// times in a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Cell,
    Word,
    Line,
}

/// Clicks on one cell closer together than this count as a double or
/// triple click.
const MULTI_CLICK: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub enum Msg {
    /// A key, stamped by the runtime when it was read.
    Key(KeyEvent, Instant),
    /// Time passes; `now` comes from the runtime so `update` stays pure.
    Tick(Instant),
    /// The fast reader's next word is due.
    ReadTick(Instant),
    /// The left mouse button went down, moved or came up at a cell, stamped
    /// by the runtime when it was read.
    Mouse {
        kind: MouseKind,
        col: u16,
        row: u16,
        at: Instant,
    },
    /// The terminal got the focus, or lost it.
    Focus(bool, Instant),
    /// Text pasted into the terminal, all at once.
    Paste(String, Instant),
    /// The mouse wheel turned one notch.
    Wheel {
        up: bool,
    },
    /// The conversation a `ReadConversation` asked for.
    Conversation {
        session_id: String,
        said: Result<Vec<Said>, String>,
    },
    /// The folders an `Effect::ListDirs` asked for.
    Dirs(DirListing),
    /// What an `Effect::PlanHooks` found to add, and the files it could not
    /// read.
    HooksPlanned {
        plans: Vec<crate::setup::Plan>,
        skipped: Vec<String>,
    },
    /// The git repos an `Effect::FindRepos` found in `root` (`asked` with
    /// `~` expanded), relative to it.
    Repos {
        asked: PathBuf,
        root: PathBuf,
        repos: Vec<PathBuf>,
    },
    /// A session `Effect::NewSession` started in `pane` asks whether to
    /// trust `dir`, its first start there.
    TrustAsked {
        pane: String,
        dir: PathBuf,
    },
    /// A pick on a menu card could not be pressed in `pane`.
    MenuPickFailed {
        pane: String,
        error: String,
    },
    /// The message a session ended its turn with, from its transcript.
    LastMessage {
        agent: AgentId,
        checkout: Checkout,
        text: String,
        at: SystemTime,
    },
    Agents(Vec<Agent>),
    /// What an `Effect::CheckVersions` found.
    Versions {
        versions: Vec<crate::update::KindVersion>,
        stale: Vec<AgentId>,
        online: bool,
    },
    /// How each updater of an `Effect::UpdateAgents` went.
    Updated(Vec<(AgentKind, Result<(), String>)>),
    /// The window of an `Effect::Login` closed: whether you logged in.
    LoginDone {
        kind: AgentKind,
        provider: Option<String>,
        result: Result<bool, String>,
    },
    /// An `Effect::Restart` failed.
    RestartFailed {
        window: String,
        error: String,
    },
    /// Listing agents failed; the last known list stays.
    AgentsFailed(String),
    /// A `Send` or `SaveConfig` effect failed in the runtime.
    EffectFailed(String),
    /// Writing the saved state failed.
    StateSaveFailed(String),
    /// A hook is waiting for `Effect::Reply` with this `req_id`.
    Ipc {
        req_id: u64,
        req: HookRequest,
        /// The checkout of the request's cwd, found by the runtime.
        checkout: Option<Checkout>,
        /// When the runtime received it.
        at: SystemTime,
        now: Instant,
    },
    /// A PreToolUse hook is waiting for `Effect::Reply` with this `req_id`;
    /// the runtime has read the file and transcript for it.
    PreTool {
        req_id: u64,
        edit: PendingEdit,
        /// When the runtime handed it over.
        at: Instant,
    },
    /// A tool finished (PostToolUse). `checkout` is the one the tool worked
    /// in: the edited file's for an edit tool, the cwd's otherwise.
    PostTool {
        session_id: String,
        checkout: Option<Checkout>,
        tool_name: String,
        tool_input: serde_json::Value,
        /// The file an edit tool touched, absolute.
        edited: Option<PathBuf>,
    },
    /// The result of an `Effect::Snapshot`.
    Snapshot {
        req: SnapshotRequest,
        result: Snapshot,
        at: SystemTime,
    },
    /// A forwarded candidate, checked by the runtime: a hook is waiting for
    /// `Effect::Reply` with this `req_id`.
    Flag {
        req_id: u64,
        req: HookRequest,
        /// The checkout of the request's cwd, found by the runtime.
        checkout: Option<Checkout>,
        verdict: Verdict,
        /// When the runtime received it.
        at: SystemTime,
    },
    /// The facts an `Effect::FlagFacts` asked for, with the user they were
    /// judged against.
    FlagFacts {
        card: u64,
        result: Result<(Facts, Me), String>,
    },
    /// The hook waiting on `req_id` went away without an answer.
    HookGone {
        req_id: u64,
    },
    /// The terminal size, from the runtime before it draws.
    Resize {
        width: u16,
        height: u16,
    },
    /// The result of an `Effect::Grep`.
    GrepDone {
        ident: String,
        result: Result<Vec<GrepHit>, String>,
    },
    Llm(LlmEvent),
    /// The answer so far of a job that streams.
    LlmPartial {
        card: u64,
        kind: crate::llm::JobKind,
        text: String,
    },
    /// The answer to a `/btw` question, entry `index` of ask window
    /// `window`, asked in `pane`.
    Btw {
        window: u64,
        index: usize,
        pane: String,
        result: Result<String, String>,
    },
    /// A `Send` for a review card reached the agent.
    SendDone {
        card: u64,
    },
    /// What a `CapturePane` effect read from the pane's screen.
    PaneCaptured {
        pane: String,
        text: Result<String, String>,
    },
    /// A `Send` for a review card failed; the card stays.
    SendFailed {
        card: u64,
        error: String,
    },
    /// The change a `ReadPeerChange` effect asked for.
    PeerChange {
        id: u64,
        checkout: Checkout,
        result: Result<crate::peer::PeerChange, String>,
    },
    /// How a `PeerCheck` effect ended, and whether the files have changed
    /// since it started.
    PeerChecked {
        job: crate::peer::CheckJob,
        result: Result<crate::peer::Checked, String>,
        moved: bool,
    },
    /// The answer to a `PeerReview` effect, and whether the files have
    /// changed since the reviewer's copy was made.
    PeerReviewed {
        id: u64,
        checkout: Checkout,
        result: Result<String, String>,
        moved: bool,
    },
    /// Whether the files of review card `card` are no longer `tree`, the
    /// ones it showed, or why that could not be told.
    ApprovalChecked {
        card: u64,
        tree: String,
        moved: Result<bool, String>,
    },
    /// The diff a `ComputeQuiz` effect asked for.
    QuizDiff {
        checkout: Checkout,
        agent: AgentId,
        from_tree: String,
        to_tree: String,
        files: Vec<FileDiff>,
        at: SystemTime,
    },
    /// The code an `Effect::ReadCode` asked for.
    CodeRead {
        card: u64,
        question: usize,
        result: Result<Snippet, String>,
    },
    /// A `ComputeReview` effect could not make its diff.
    ReviewFailed {
        req: ReviewRequest,
        error: String,
    },
    /// The diff a `ComputeReview` effect asked for.
    ReviewComputed {
        req: ReviewRequest,
        from_tree: String,
        to_tree: String,
        files: Vec<FileDiff>,
        at: SystemTime,
    },
    /// The open PRs an `Effect::ListPrs` asked for.
    PrList(Result<crate::pr::PrListing, String>),
    /// The PR an `Effect::OpenPr` made ready, with GitHub's diff of it.
    /// `asked` is the request's repo and number.
    PrOpened {
        asked: (Option<String>, u64),
        result: Result<
            (
                crate::pr::PrInfo,
                crate::pr::checkout::PrCheckout,
                crate::pr::GhDiffRead,
            ),
            String,
        >,
    },
    /// What an `Effect::PostReview` for review card `card` did.
    ReviewPosted {
        card: u64,
        result: Result<(), crate::pr::PostError>,
    },
    /// The PR on card `card` checked out and read again (`Effect::RefreshPr`).
    PrRefreshed {
        card: u64,
        result: Result<
            (
                crate::pr::PrInfo,
                crate::pr::checkout::PrCheckout,
                crate::pr::GhDiffRead,
            ),
            String,
        >,
    },
}

/// A diff for the review board, computed by the runtime: from `from_tree`
/// (the branch base when `None`) to a fresh snapshot of the checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewRequest {
    pub checkout: Checkout,
    pub agent: AgentId,
    pub from_tree: Option<String>,
    pub full_branch: bool,
    /// The card to refresh (`r`). `None` means the agent finished a round:
    /// refresh the checkout's review card, or make one if the diff is not empty.
    pub card: Option<u64>,
    /// A PR's base branch: the first round diffs from its merge base with HEAD
    /// instead of the default branch's.
    pub base_ref: Option<String>,
}

/// Work for the runtime. `update` never does I/O itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Send {
        agent: AgentId,
        text: String,
        /// The review card this sends; it closes only once the send succeeds.
        card: Option<u64>,
    },
    Reply {
        req_id: u64,
        decision: HookReply,
    },
    Llm(LlmJob),
    /// Ask `question` with Claude Code's `/btw` in `pane`; the answer comes
    /// back as `Msg::Btw`.
    Btw {
        window: u64,
        index: usize,
        pane: String,
        question: String,
    },
    /// Look up the user and the facts for `action`, for a question card.
    FlagFacts {
        card: u64,
        cwd: PathBuf,
        action: Action,
    },
    /// Append a line to the flag log.
    LogFlag(serde_json::Value),
    /// Append a line, stamped with the time, to the activity log.
    LogActivity(serde_json::Value),
    /// Write the config to disk. (Saved state is written by the runtime
    /// whenever `App::state_to_save` has something.)
    SaveConfig,
    ComputeReview(ReviewRequest),
    /// Diff a quiz-mode checkout from `from_tree` (the branch base when
    /// `None`) to a fresh snapshot, for a quiz card.
    ComputeQuiz {
        checkout: Checkout,
        agent: AgentId,
        from_tree: Option<String>,
    },
    /// Read what a peer-mode checkout's finished turn changed.
    ReadPeerChange(crate::peer::PeerRequest),
    /// Run a peer-mode project's check, stopping one still running there.
    PeerCheck(crate::peer::CheckJob),
    /// Stop the check running in a project.
    StopPeerCheck(Checkout),
    /// Have another agent review a change, in a copy of it.
    PeerReview(crate::peer::PeerJob),
    /// Read the code around a quiz question's `code_ref`.
    ReadCode(CodeRequest),
    /// Snapshot a step-mode checkout's working tree, and diff it from the
    /// request's tree.
    Snapshot(SnapshotRequest),
    /// `git grep` for a whole word in the checkout (`gd` on a step card).
    Grep {
        checkout: Checkout,
        ident: String,
    },
    /// `g` on a permission card, or Enter on an idle agent: switch tmux to
    /// the pane's window.
    GoToWindow {
        pane: String,
    },
    /// Read the text on a pane's screen, for the empty screen's live view.
    CapturePane {
        pane: String,
    },
    /// Read a session's conversation from its transcript, for scrolling
    /// back in the live view.
    ReadConversation {
        session_id: String,
    },
    /// Read the message a session ended its turn with, in case it asks
    /// for an answer.
    ReadLastMessage {
        agent: AgentId,
        session_id: String,
        checkout: Checkout,
    },
    /// Close a pane, ending the agent in it.
    ClosePane {
        pane: String,
    },
    /// Find the git repos in `root`, for the workspace box.
    FindRepos {
        root: PathBuf,
    },
    /// Work out which of aq's hooks the installed agents lack.
    PlanHooks,
    /// Add the hooks of these plans to the agents' files.
    WriteHooks(Vec<crate::setup::Plan>),
    /// Start Claude in each of `dirs`, as windows of aq's own tmux session.
    OpenWorkspace {
        /// The workspace's name, which tags each new window.
        group: String,
        dirs: Vec<PathBuf>,
        /// Added to each session's system prompt: how to reach the others.
        system: String,
    },
    /// Say yes to the trust menu of the new session in `pane`.
    TrustFolder {
        pane: String,
    },
    /// Send `/model` to a session, and say yes if Claude Code asks whether
    /// to switch.
    SwitchModel {
        agent: AgentId,
        model: &'static str,
    },
    /// Open session `from`'s work in agent `to`, in a new window, and go
    /// there.
    Handoff {
        from: crate::persist::OpenSession,
        to: AgentKind,
    },
    /// Press Shift+Tab in a session until its footer shows `mode`.
    SetPermissionMode {
        agent: AgentId,
        mode: &'static str,
    },
    /// Pick option `choice` of the menu on `pane`'s screen, if the screen
    /// still shows `menu`.
    PickMenu {
        pane: String,
        menu: crate::agents::ScreenMenu,
        choice: usize,
    },
    /// Press Escape in a pane, stopping the agent's turn.
    Interrupt {
        pane: String,
    },
    /// Press Ctrl-L in a pane, so Claude Code draws its screen again.
    Redraw {
        pane: String,
    },
    /// Start `claude` in a new tmux window in `dir`, made first if it is
    /// not there, with `prompt` as its first message if there is one.
    /// Start each session again in its tmux session and window, with
    /// `claude --resume`.
    Reopen(Vec<crate::persist::OpenSession>),
    /// Run the command that logs in to `kind` (for pi, to `provider`) in a
    /// popup over aq.
    Login {
        kind: AgentKind,
        provider: Option<String>,
    },
    /// Restart session `session`, whose agent is `agent`, in its own pane
    /// after a login, and have it `carry_on` with its last prompt.
    RestartLoggedIn {
        agent: AgentId,
        session: crate::persist::OpenSession,
        carry_on: bool,
    },
    /// Restart session `session`, whose agent is `agent`, in its own pane.
    Restart {
        agent: AgentId,
        session: crate::persist::OpenSession,
    },
    /// Read each installed agent's version, and with `online` the newest
    /// released, and which of `agents` run an older program than the one
    /// installed.
    CheckVersions {
        agents: Vec<(AgentId, AgentKind)>,
        online: bool,
    },
    /// Run the updater of each of these agents.
    UpdateAgents(Vec<AgentKind>),
    NewSession {
        agent: AgentKind,
        dir: PathBuf,
        prompt: Option<String>,
        /// In a git worktree of its own, made by `claude --worktree`.
        worktree: bool,
    },
    /// List the folders matching `typed`, a path as `new_session::resolve`
    /// reads it against `base`, for the new session's folder box.
    ListDirs {
        typed: String,
        base: PathBuf,
    },
    /// Copy the screen's text under a selection (row by row, as a terminal
    /// selects) to the tmux buffer, and so the clipboard.
    Copy(Selection),
    /// Copy `text` to the tmux buffer, and so the clipboard.
    CopyText(String),
    /// Open `path` at `line` in $VISUAL or $EDITOR, in a tmux popup over aq.
    Edit {
        dir: PathBuf,
        path: PathBuf,
        line: u32,
    },
    /// Show a session's own window in a tmux popup over aq, the size of a tall
    /// window, with `command` (`/mcp`) typed in its box if `type_it` and
    /// the box is empty when the popup opens.
    SessionPopup {
        session: String,
        window: u32,
        pane: String,
        title: String,
        command: &'static str,
        type_it: bool,
    },
    /// A new Claude session in a popup over aq, in a folder of its own,
    /// gone when it closes.
    QuickSession,
    /// Open a shell in a tmux popup over aq, gone when the shell exits.
    Shell {
        dir: PathBuf,
        title: String,
        /// Whose last suggested command to have typed in, if any.
        session_id: Option<String>,
        /// A command to have typed in instead, picked from the `c` list.
        command: Option<String>,
    },
    /// List the open PRs of the repos `dirs` are checkouts of.
    ListPrs {
        dirs: Vec<PathBuf>,
    },
    /// Make PR `number` of `repo` (else `dir`'s repo) ready for review.
    /// `known` holds every known session's checkout.
    OpenPr {
        dir: PathBuf,
        repo: Option<String>,
        number: u64,
        known: Vec<PathBuf>,
    },
    /// Merge PR `number` of `repo` by `method`, from clone `main`, if its
    /// head is what was `reviewed`.
    MergePr {
        main: PathBuf,
        repo: String,
        number: u64,
        method: crate::config::MergeMethod,
        reviewed: crate::pr::Reviewed,
    },
    /// Whether the files of `checkout` still are `tree`, the ones that
    /// review card `card` shows. `Msg::ApprovalChecked` answers.
    CheckApproval {
        card: u64,
        checkout: Checkout,
        tree: String,
    },
    /// Remove the worktree `dir` that aq made for a PR, from clone `main`.
    RemovePrWorktree {
        main: PathBuf,
        dir: PathBuf,
    },
    /// Post `body` as a review of PR `number` of `repo`, if its head on
    /// GitHub is still `head_sha`; for review card `card`. `earlier`:
    /// attempts that may have posted it already.
    PostReview {
        dir: PathBuf,
        repo: String,
        number: u64,
        head_sha: String,
        body: serde_json::Value,
        card: u64,
        earlier: Option<crate::pr::app::Uncertain>,
    },
    /// Check out someone else's PR again at its head, and read it and
    /// GitHub's diff of it again, for review card `card`.
    RefreshPr {
        card: u64,
        info: crate::pr::PrInfo,
        main: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// `W`, `T` and `b`: side questions about the session of the current
    /// card or the picked session.
    Ask(Box<crate::ask::AskState>),
    /// `c` on the review board: typing a comment.
    Comment(CommentDraft),
    /// `n` or `e` on a step card: typing the reason.
    StepReason(ReasonDraft),
    /// `gd` on a step card: where the identifier appears.
    Search(SearchList),
    /// `r` on a question: its words one at a time.
    Reader(Box<crate::reader::Reader>),
    /// `S`: the stashed questions, `cursor` on one.
    Stash { cursor: usize },
    /// `o` on a choice card: typing an answer that is none of the options.
    OwnAnswer(crate::choice::OwnAnswerDraft),
    /// `n` on a permission card: typing the reason Claude reads.
    Deny(DenyDraft),
    /// `i` on a quiz card: typing a free-text answer.
    QuizAnswer(AnswerDraft),
    /// `m` on a quiz card: the code behind a question.
    QuizCode { card: u64, question: usize },
    /// F1: the help page, scrolled down by `scroll` lines.
    Help { scroll: u16 },
    /// The tour, on a first run or after F2: page `page`.
    Tour { page: usize },
    /// `i` on the empty screen: a message being typed to an agent.
    Prompt(PromptDraft),
    /// `x` on the empty screen: asking before closing an agent's pane.
    CloseAgent(AgentId),
    /// `N`: the first prompt for a new session.
    NewSession(NewSessionDraft),
    /// `O`: opening a workspace.
    Workspace(crate::workspace::WorkspaceDraft),
    /// New sessions ask whether to trust their folders: the first of
    /// `App::pending_trust`.
    Trust,
    /// `a` on the tour's hooks page: the hooks aq would add, waiting for a
    /// yes. The tour comes back at `page`.
    SetupHooks {
        plans: Vec<crate::setup::Plan>,
        page: usize,
    },
    /// `m` on the empty screen: choosing a model for an agent.
    Model(AgentId),
    /// `F`: choosing the agent to take over a session's work.
    Handoff(AgentId),
    /// Picking a session's permission mode.
    PermissionMode(AgentId),
    /// `F4`: the settings window.
    Settings(crate::settings::SettingsView),
    /// `:`: typing a command.
    Command(TextInput),
    /// `c` with more than one link or code: choosing which to copy.
    Copy(crate::copy::CopyPick),
    /// `R`: picking a PR to review.
    PrFinder(Box<crate::pr::app::PrFinder>),
    /// `s`, `a` or `X` on someone else's PR card: the review's summary.
    PrSubmit {
        card: u64,
        event: crate::pr::place::Event,
        input: TextInput,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptDraft {
    pub agent: AgentId,
    pub input: TextInput,
    /// `A`: the message goes to every session in this tmux session.
    pub group: Option<String>,
    /// What Claude Code suggests sending next, shown in lighter text until
    /// typed over; Tab or Ctrl-F fills it in.
    pub suggestion: Option<String>,
}

impl PromptDraft {
    /// The part of the suggestion still to type, when what is typed is the
    /// start of it.
    pub fn ghost(&self) -> Option<&str> {
        let s = self.suggestion.as_deref()?;
        s.strip_prefix(self.input.text().as_str())
            .filter(|rest| !rest.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentDraft {
    pub card: u64,
    pub target: Target,
    pub input: TextInput,
}

/// What the picked session's last reply is wanted for, once it is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyFor {
    /// `r`: to read fast.
    Reader,
    /// `c`: to copy a link or code from.
    Copy,
}

pub struct App {
    pub queue: Queue,
    pub agents: Vec<Agent>,
    pub config: Config,
    pub themes: Vec<Theme>,
    pub theme_idx: usize,
    pub overlay: Option<Overlay>,
    pub status_msg: Option<Status>,
    /// The agent new sessions run, from the config as aq started.
    pub starts: AgentKind,
    pub quit: bool,
    /// Last sent review round per checkout root.
    pub rounds: BTreeMap<PathBuf, LastRound>,
    /// The peer review under way per checkout root.
    pub peers: BTreeMap<PathBuf, crate::peer::Peer>,
    /// Review cards whose message is on its way, with the status to show once it lands.
    pub(crate) sending: BTreeMap<u64, String>,
    /// Messages of cards in `sending` held until their agent is at its
    /// prompt, with the agent.
    pub(crate) held: BTreeMap<u64, (AgentId, String)>,
    /// New sessions waiting on Claude Code's trust question, by pane and
    /// folder, oldest first; the trust box shows the first.
    pub(crate) pending_trust: VecDeque<(String, PathBuf)>,
    /// Panes whose menu was let go to the window: it makes no menu card
    /// until it leaves the screen.
    pub(crate) menus_in_window: BTreeSet<String>,
    /// Panes whose login was left to the window: no login card until the
    /// error leaves the screen.
    pub(crate) logins_in_window: BTreeSet<String>,
    /// Panes restarted after a login, and when: the resumed screen still
    /// shows the old error for a moment.
    pub(crate) logins_settling: BTreeMap<String, Instant>,
    /// Panes whose plan was approved on its card, with the agent polls
    /// left to wait for Claude Code's own plan menu: it ignores the hook's
    /// answer and asks again, and aq picks yes in it for you.
    pub(crate) plans_approved: BTreeMap<String, u8>,
    pub steps: Steps,
    /// Terminal size as last reported by the runtime.
    pub(crate) screen: Option<(u16, u16)>,
    pub shell: Shell,
    /// The latest time a message carried.
    pub(crate) now: Option<Instant>,
    /// The card on screen, and when and how it got there.
    pub(crate) shown: Option<Shown>,
    /// The card on screen, if its hook went away (answered in the window or
    /// timed out): it stays until a key moves on, and sends nothing.
    pub(crate) stale: Option<u64>,
    /// The review card whose approval waits for its files to be checked, and
    /// the tree it showed when `a` was pressed.
    checking_approval: Option<(u64, String)>,
    pub(crate) next_card_id: u64,
    /// Calls you allowed on held cards, for Claude Code asking again.
    pub(crate) allowed_held: Vec<crate::permission::AllowedCall>,
    /// Grey calls waiting for Haiku, by the id of their Haiku job.
    pub(crate) pending_flags: std::collections::HashMap<u64, crate::flagged::PendingFlag>,
    /// Haiku's answer on a question or option-menu card, kept while its
    /// target's facts are looked up.
    pub(crate) question_flags: std::collections::HashMap<u64, crate::flagged::QuestionSaid>,
    /// When Esc was last pressed on the empty screen; a second one soon
    /// after stops the picked agent.
    esc_at: Option<Instant>,
    /// Saved drafts and quizzes waiting for their card to come back.
    pub(crate) unclaimed: crate::persist::Unclaimed,
    /// The state as last handed out to be written; `None` after a failed
    /// write, so the next look writes it again.
    pub(crate) saved: Option<crate::persist::SavedState>,
    /// The Claude sessions open in tmux, as last seen, for `state.json`.
    pub(crate) open_sessions: Vec<crate::persist::OpenSession>,
    /// Each installed agent's version, and the newest released once asked.
    pub(crate) versions: Vec<crate::update::KindVersion>,
    /// Sessions that run an older program than the one installed.
    pub(crate) old_sessions: BTreeSet<AgentId>,
    /// When versions were last checked, and the registry last asked.
    versions_checked: Option<Instant>,
    registry_asked: Option<Instant>,
    /// Sessions, by id, to restart once their turn ends.
    restart_after_turn: BTreeSet<String>,
    /// Panes restarted, each with the agent it had, so its cards follow
    /// the agent that resumes there.
    pub(crate) restarted: BTreeMap<String, AgentId>,
    /// `:update` ran: once versions are read again, the sessions running
    /// an old program restart.
    restart_stale: bool,
    /// Whether a list of agents has come yet; the first decides whether
    /// last run's sessions are reopened.
    pub(crate) agents_seen: bool,
    /// Sessions are being reopened: the list saved stays until one shows.
    pub(crate) reopening: bool,
    /// When several sessions ended in one look, as at a shutdown: the
    /// list saved stays as it was until `SHUTDOWN_GRACE` has passed.
    pub(crate) sessions_held: Option<Instant>,
    /// The idle agent picked on the empty screen, to go to with Enter.
    pub(crate) picked: Option<AgentId>,
    /// The sessions you sent a message to, the latest first, for Tab.
    pub(crate) messaged: Vec<AgentId>,
    /// Question cards put aside with `x`, the latest first, while their
    /// session still waits on them. `S` lists them.
    pub(crate) stashed: Vec<Card>,
    /// The last screen read from a pane, for the empty screen's live view.
    pub preview: Option<Preview>,
    /// A `CapturePane` is on its way, so another is not asked for.
    pub(crate) capturing: bool,
    /// The pane last sent Ctrl-L for a system broadcast on its screen; it
    /// is sent once, until the broadcast has gone.
    pub(crate) redrawn: Option<String>,
    /// Messages typed on the empty screen, waiting for their agent to be at
    /// its prompt.
    pub(crate) prompts: BTreeMap<AgentId, String>,
    /// Checkouts each session (by id) worked in this turn, its own or not,
    /// from its tool hooks. Each gets its card when the turn ends.
    pub(crate) touched: BTreeMap<String, BTreeSet<Checkout>>,
    /// 0: the live view shows the picked agent's screen. More: it shows
    /// its conversation, scrolled up this many rows less one from the end.
    pub live_scroll: usize,
    /// Zen mode: the session screen hides its tabs and shows the session in
    /// the cards' column. `z` turns it on and off; kept across restarts.
    pub zen: bool,
    /// Text typed in boxes that have closed, sent or not, oldest first;
    /// Ctrl-P and Ctrl-N bring it back. Kept across restarts.
    pub typed: Vec<String>,
    /// Ctrl-P is going back through `typed`: where it is, and the text the
    /// box held before, which Ctrl-N past the newest puts back.
    recall: Option<(usize, String)>,
    /// Ask windows opened so far: each one's id, so a `/btw` answer for a
    /// closed window never lands in a later one.
    pub(crate) asks_opened: u64,
    /// Text being selected with the mouse: from where the button went down
    /// to where it is now. Drawn reversed; copied when the button comes up.
    pub selection: Option<Selection>,
    /// The last click: where, when, and how many came in a row there.
    last_click: Option<((u16, u16), Instant, u8)>,
    /// The tour's practice: which step it is on.
    pub(crate) practice: Option<usize>,
    /// The tour's made-up sessions, listed in place of the real ones while
    /// its sessions practice lasts.
    pub(crate) practice_agents: Vec<Agent>,
    /// The conversation last read, and whose.
    pub conversation: Option<(String, Result<Vec<Said>, String>)>,
    /// A `ReadConversation` is on its way.
    pub(crate) reading_conversation: bool,
    /// The session whose last reply `r` reads fast, once its conversation
    /// is read.
    pub(crate) read_reply: Option<(String, ReplyFor)>,
    /// The PRs under review, by the folder each is checked out in.
    pub(crate) pr_reviews: BTreeMap<PathBuf, crate::pr::app::PrReview>,
    /// `D` on a PR card: the card whose review is asked about closing.
    pub(crate) closing_pr: Option<u64>,
    /// The merge question `a` asked on a PR card.
    pub(crate) merging_pr: Option<crate::pr::app::MergeAsk>,
    /// What is under way on someone else's PR cards.
    pub(crate) pr_cards: crate::pr::app::PrCards,
    /// The card the activity log last wrote a line for, and when.
    pub(crate) activity_at: Option<(u64, Instant)>,
    /// The desktop notifications, and whether you are at aq to need none.
    pub(crate) notify: crate::notify::Notify,
}

/// A pane's screen as last read, or why it could not be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub pane: String,
    pub text: Result<String, String>,
}

/// The card on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shown {
    pub id: u64,
    /// When it got there; `None` until a message with a time arrives after
    /// the card changed.
    pub at: Option<Instant>,
    /// It took the screen from another card without a key of the user's.
    pub preempted: bool,
}

/// Shown while a message waits for its agent to be at its prompt.
pub const QUEUED_STATUS: &str =
    "Queued: sends when the agent is at its prompt. The same key takes it back";
/// The same, when the agent is not at its prompt because it asked something
/// that has a card of its own.
pub const QUEUED_ASKED: &str =
    "Queued: the agent waits for your answer on another card (Space). The same key takes it back";
/// The same, when the agent's input box holds text typed and not sent.
pub const QUEUED_TYPED: &str =
    "Queued: the agent has text typed in its box. Clear it there, or the same key takes this back";
/// The same, when the agent's turn is over but its input box is not on its
/// screen, as when a /btw panel is left open.
pub const QUEUED_HIDDEN: &str = "Queued: the agent's input box is hidden, perhaps by a /btw panel. Close it there, or the same key takes this back";

/// What p on the empty screen sends: the skill that drafts, checks and opens a PR.
pub const PR_COMMAND: &str = "/create-pr";

/// The models `m` on the empty screen offers: the key that picks each, and
/// the alias `/model` takes.
pub const MODELS: [(char, &str); 4] = [
    ('f', "fable"),
    ('o', "opus"),
    ('s', "sonnet"),
    ('h', "haiku"),
];

/// The keys that pick a permission mode, with the mode's name as
/// `PERMISSION_MODES` has it.
pub const PERMISSION_KEYS: [(char, &str); 4] = [
    ('a', "auto"),
    ('m', "manual"),
    ('e', "accept edits"),
    ('p', "plan"),
];

/// How long the saved sessions are kept after several end at once, in case
/// aq is about to be stopped too.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

/// How often `a` finds that a review card's files have changed before it
/// approves all the same: something other than the session may write there
/// all the time.
const MOVED_MAX: u32 = 2;

/// How often aq reads the agents' versions and finds sessions running an
/// older program than the one installed.
const VERSIONS_EVERY: Duration = Duration::from_secs(10 * 60);
/// How often aq asks npm for the newest releases.
const REGISTRY_EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// How long a status message stays on screen.
pub const STATUS_FOR: Duration = Duration::from_secs(5);

/// A status line message. Its clock starts at the first tick after it is set,
/// so `update` never reads the real clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub text: String,
    shown_at: Option<Instant>,
}

impl App {
    /// `themes` must not be empty.
    pub fn new(config: Config, themes: Vec<Theme>) -> Self {
        let theme_idx = themes
            .iter()
            .position(|t| t.name == config.theme)
            .unwrap_or(0);
        let starts = config.agent();
        App {
            queue: Queue::new(),
            agents: Vec::new(),
            config,
            themes,
            theme_idx,
            overlay: None,
            status_msg: None,
            starts,
            quit: false,
            rounds: BTreeMap::new(),
            peers: BTreeMap::new(),
            sending: BTreeMap::new(),
            held: BTreeMap::new(),
            pending_trust: VecDeque::new(),
            menus_in_window: BTreeSet::new(),
            logins_in_window: BTreeSet::new(),
            logins_settling: BTreeMap::new(),
            plans_approved: BTreeMap::new(),
            steps: Steps::default(),
            screen: None,
            shell: Shell::default(),
            now: None,
            shown: None,
            stale: None,
            checking_approval: None,
            next_card_id: 0,
            allowed_held: Vec::new(),
            pending_flags: Default::default(),
            question_flags: Default::default(),
            esc_at: None,
            unclaimed: Default::default(),
            saved: Some(Default::default()),
            open_sessions: Vec::new(),
            versions: Vec::new(),
            old_sessions: BTreeSet::new(),
            versions_checked: None,
            registry_asked: None,
            restart_after_turn: BTreeSet::new(),
            restarted: BTreeMap::new(),
            restart_stale: false,
            agents_seen: false,
            reopening: false,
            sessions_held: None,
            picked: None,
            messaged: Vec::new(),
            stashed: Vec::new(),
            preview: None,
            capturing: false,
            redrawn: None,
            prompts: BTreeMap::new(),
            touched: BTreeMap::new(),
            live_scroll: 0,
            zen: false,
            typed: Vec::new(),
            recall: None,
            asks_opened: 0,
            selection: None,
            last_click: None,
            practice: None,
            practice_agents: Vec::new(),
            conversation: None,
            reading_conversation: false,
            read_reply: None,
            pr_reviews: BTreeMap::new(),
            closing_pr: None,
            merging_pr: None,
            pr_cards: Default::default(),
            activity_at: None,
            notify: Default::default(),
        }
    }

    pub fn theme(&self) -> &Theme {
        &self.themes[self.theme_idx]
    }

    /// The keys row along the bottom shows: F3 turned it on, or the tour,
    /// which tells you which key to press, is on.
    pub fn keys_shown(&self) -> bool {
        self.config.show_keys
            || self.practice.is_some()
            || matches!(self.overlay, Some(Overlay::Tour { .. }))
    }

    pub fn status_text(&self) -> Option<&str> {
        self.status_msg.as_ref().map(|s| s.text.as_str())
    }

    pub fn set_status(&mut self, text: impl Into<String>) {
        self.status_msg = Some(Status {
            text: text.into(),
            shown_at: None,
        });
    }

    fn expire_status(&mut self, now: Instant) {
        let Some(status) = &mut self.status_msg else {
            return;
        };
        let shown_at = *status.shown_at.get_or_insert(now);
        if now.duration_since(shown_at) >= STATUS_FOR {
            self.status_msg = None;
        }
    }

    pub fn agent(&self, id: &AgentId) -> Option<&Agent> {
        self.agents
            .iter()
            .chain(&self.practice_agents)
            .find(|a| &a.id == id)
    }

    /// The session a hook came from: the one in its pane, else the one with
    /// its session id.
    pub(crate) fn hook_agent(&self, pane: Option<&str>, session_id: &str) -> Option<&Agent> {
        self.agents
            .iter()
            .find(|a| pane == Some(a.id.pane.as_str()))
            .or_else(|| self.agents.iter().find(|a| a.session_id == session_id))
    }

    /// The window name of `id`'s session, or its pane when it has gone.
    /// Which agent runs session `id`; Claude Code when the session is not
    /// known.
    pub fn agent_kind(&self, id: &AgentId) -> AgentKind {
        self.agent(id).map_or(AgentKind::Claude, |a| a.kind)
    }

    /// Whether session `id` runs Claude Code, whose own command `what` is.
    /// If it does not, the status line says so.
    pub(crate) fn runs_claude(&mut self, id: &AgentId, what: &str) -> bool {
        let kind = self.agent_kind(id);
        if !kind.has_claude_code_ui() {
            self.set_status(format!(
                "{what} is Claude Code's own: this is a {} session",
                kind.name()
            ));
        }
        kind.has_claude_code_ui()
    }

    /// The name of the agent the card on show comes from.
    pub fn current_agent_name(&self) -> &'static str {
        self.queue
            .current()
            .map_or(AgentKind::Claude, |c| self.agent_kind(&c.agent))
            .name()
    }

    pub fn window_name(&self, id: &AgentId) -> String {
        self.agent(id)
            .map_or_else(|| id.pane.clone(), |a| a.window_name.clone())
    }

    /// The agents in window order, as the empty screen lists them.
    pub fn agents_in_order(&self) -> Vec<&Agent> {
        let listed = if self.practice_agents.is_empty() {
            &self.agents
        } else {
            &self.practice_agents
        };
        let mut agents: Vec<&Agent> = listed.iter().collect();
        agents.sort_by(|a, b| (a.row(), a.window_index).cmp(&(b.row(), b.window_index)));
        agents
    }

    /// The agent picked on the empty screen. Until one is picked, or once the
    /// pick is gone, the first waiting agent, else the first agent.
    pub fn picked_agent(&self) -> Option<&Agent> {
        let agents = self.agents_in_order();
        agents
            .iter()
            .find(|a| Some(&a.id) == self.picked.as_ref())
            .or(agents.iter().find(|a| a.waiting))
            .or(agents.first())
            .copied()
    }

    /// Notes that you sent `agent` a message, for Tab. Only the latest few
    /// are kept.
    pub(crate) fn note_messaged(&mut self, agent: &AgentId) {
        self.messaged.retain(|a| a != agent);
        self.messaged.insert(0, agent.clone());
        self.messaged.truncate(10);
    }

    /// h/l or j/k pick an agent on the empty screen; Tab goes to the one
    /// you last sent a message to; Enter or i write it a message; a sends
    /// it the approve message; g goes to its window; p asks it to open a pull request; m picks its model.
    fn on_empty_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ids: Vec<AgentId> = self
            .agents_in_order()
            .iter()
            .map(|a| a.id.clone())
            .collect();
        let Some(current) = self.picked_agent().map(|a| a.id.clone()) else {
            return Vec::new();
        };
        let i = ids.iter().position(|id| *id == current).unwrap_or(0);
        let n = ids.len();
        match key.code {
            KeyCode::Char('j' | 'l') | KeyCode::Down | KeyCode::Right => {
                self.picked = Some(ids[(i + 1) % n].clone());
                self.live_scroll = 0;
                return self.capture_picked();
            }
            KeyCode::Char('k' | 'h') | KeyCode::Up | KeyCode::Left => {
                self.picked = Some(ids[(i + n - 1) % n].clone());
                self.live_scroll = 0;
                return self.capture_picked();
            }
            KeyCode::Tab => {
                // The latest other than this one: from the latest, the one
                // before, and from that, back again.
                let last = self
                    .messaged
                    .iter()
                    .find(|id| **id != current && ids.contains(id))
                    .cloned();
                let Some(last) = last else {
                    self.set_status("No other session messaged yet: h/l picks one");
                    return Vec::new();
                };
                self.picked = Some(last);
                self.live_scroll = 0;
                return self.capture_picked();
            }
            KeyCode::PageUp => return self.scroll_live(true, self.live_page()),
            KeyCode::PageDown => return self.scroll_live(false, self.live_page()),
            KeyCode::Home => return self.scroll_live(true, usize::MAX),
            KeyCode::Char('G') | KeyCode::End => self.live_scroll = 0,
            KeyCode::Char('X') => return self.restart_session(Some(current)),
            KeyCode::Char('g') => {
                return vec![Effect::GoToWindow { pane: current.pane }];
            }
            KeyCode::Char('p') => return self.ask_for_pr(current),
            KeyCode::Char('z') => {
                self.zen = !self.zen;
                self.set_status(if self.zen {
                    "Zen mode: z shows the tabs again"
                } else {
                    "Zen mode off"
                });
            }
            KeyCode::Char('C') if self.runs_claude(&current, "/mcp") => {
                return self.open_slash("/mcp");
            }
            KeyCode::Char('c') => return self.want_reply(ReplyFor::Copy),
            KeyCode::Char(c @ '1'..='9') => return self.send_saved(current, c),
            KeyCode::Char('r') => return self.want_reply(ReplyFor::Reader),
            KeyCode::Char('m') if self.runs_claude(&current, "The model menu") => {
                self.open_model(current);
            }
            KeyCode::Char('P') if self.runs_claude(&current, "The permission mode") => {
                self.overlay = Some(Overlay::PermissionMode(current));
            }
            // Said on the status line: not Claude Code's session.
            KeyCode::Char('C' | 'm' | 'P') => {}
            KeyCode::Esc => return self.on_empty_esc(current),
            KeyCode::Char('s') => return self.push_queued(current),
            KeyCode::Char('I') => return self.stop_and_send(current),
            KeyCode::Char('x') => self.overlay = Some(Overlay::CloseAgent(current)),
            KeyCode::Enter | KeyCode::Char('i') => {
                let suggestion = self.agent(&current).and_then(|a| a.suggestion.clone());
                self.overlay = Some(Overlay::Prompt(PromptDraft {
                    agent: current,
                    input: TextInput::single_line(),
                    group: None,
                    suggestion,
                }));
            }
            KeyCode::Char('a') => return self.send_prompt(current, APPROVE_MESSAGE.to_string()),
            KeyCode::Char('A') => {
                let group = self.picked_agent().map(|a| a.row().to_string());
                self.overlay = Some(Overlay::Prompt(PromptDraft {
                    agent: current,
                    input: TextInput::single_line(),
                    group,
                    suggestion: None,
                }));
            }
            _ => {}
        }
        Vec::new()
    }

    /// Esc twice within `DOUBLE_ESC` stops the agent: its turn is
    /// interrupted and a message queued for it is dropped. One Esc only says
    /// so, since stopping by accident costs the turn's work.
    fn on_empty_esc(&mut self, agent: AgentId) -> Vec<Effect> {
        const DOUBLE_ESC: Duration = Duration::from_millis(800);
        let now = self.now.unwrap_or_else(Instant::now);
        let name = self.window_name(&agent);
        let second = self
            .esc_at
            .take()
            .is_some_and(|t| now.duration_since(t) <= DOUBLE_ESC);
        if !second {
            self.esc_at = Some(now);
            self.set_status(format!("Esc again to stop {name}"));
            return Vec::new();
        }
        let dropped = self.prompts.remove(&agent).is_some();
        let working = self.agent(&agent).is_some_and(|a| !a.waiting);
        let what = match (working, dropped) {
            (true, true) => "Stopped {name} and dropped its queued message",
            (true, false) => "Stopped {name}",
            (false, true) => "Dropped the message queued for {name}",
            (false, false) => "{name} is not working on anything",
        };
        self.set_status(what.replace("{name}", &name));
        if working {
            vec![Effect::Interrupt { pane: agent.pane }]
        } else {
            Vec::new()
        }
    }

    /// s: the message queued for a working agent goes into its input box
    /// now, and the agent queues it itself to read at its next step. Not
    /// while its box holds your typing or is covered, or a question of its
    /// own is open, since the paste would land there.
    fn push_queued(&mut self, agent: AgentId) -> Vec<Effect> {
        let name = self.window_name(&agent);
        if !self.prompts.contains_key(&agent) {
            self.set_status(format!("No message queued for {name}"));
            return Vec::new();
        }
        let asked = self.queued_status(&agent) == QUEUED_ASKED;
        let empty_box = self
            .agent(&agent)
            .is_some_and(|a| a.input == InputBox::Empty);
        if asked || !empty_box {
            let why = if asked {
                format!("{name} is asking something: answer it, then this is sent")
            } else if self.prompt_has_text(&agent) {
                format!("{name} has text typed in its box: clear it there first")
            } else {
                format!("{name}'s input box is not on its screen, so nothing can go in yet")
            };
            self.set_status(why);
            return Vec::new();
        }
        let text = self.prompts.remove(&agent).expect("queued");
        self.set_status(format!("Pushed the queued message to {name}"));
        vec![Effect::Send {
            agent,
            text,
            card: None,
        }]
    }

    /// I: stops the agent's turn, as Esc Esc does, but keeps the message
    /// queued for it, so it is sent once the agent is back at its prompt.
    fn stop_and_send(&mut self, agent: AgentId) -> Vec<Effect> {
        let name = self.window_name(&agent);
        if !self.prompts.contains_key(&agent) {
            self.set_status(format!("No message queued for {name}"));
            return Vec::new();
        }
        if self.agent(&agent).is_some_and(|a| a.waiting) {
            self.set_status(self.queued_status(&agent));
            return Vec::new();
        }
        self.set_status(format!("Stopping {name}, then sending its queued message"));
        vec![Effect::Interrupt { pane: agent.pane }]
    }

    /// y or Enter closes the agent's pane; n, q or Esc keeps it.
    fn on_close_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::CloseAgent(agent)) = &self.overlay else {
            return Vec::new();
        };
        let agent = agent.clone();
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.overlay = None;
                let name = self.window_name(&agent);
                self.set_status(format!("Closed {name}"));
                vec![Effect::ClosePane { pane: agent.pane }]
            }
            KeyCode::Char('n' | 'q') | KeyCode::Esc => {
                self.overlay = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn on_prompt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Prompt(draft)) = &mut self.overlay else {
            return Vec::new();
        };
        let complete = key.code == KeyCode::Tab
            || (key.code == KeyCode::Char('f') && key.modifiers.contains(KeyModifiers::CONTROL));
        if complete {
            if let Some(s) = draft.ghost().and(draft.suggestion.clone()) {
                draft.input = TextInput::single_line_with(&s);
            }
            return Vec::new();
        }
        let text = match draft.input.handle_key(key) {
            InputEvent::Editing => return Vec::new(),
            InputEvent::Cancel => None,
            InputEvent::Submit(text) => Some(text),
        };
        let Some(Overlay::Prompt(draft)) = self.overlay.take() else {
            return Vec::new();
        };
        match text.filter(|t| !t.trim().is_empty()) {
            Some(text) => match draft.group {
                Some(group) => self.send_to_group(&group, text.trim()),
                None => self.send_prompt(draft.agent, text.trim().to_string()),
            },
            // On the sessions view the Esc that closes the box is also the
            // first of the two that stop the session, as in Claude Code.
            None if key.code == KeyCode::Esc
                && self.queue.current().is_none()
                && draft.group.is_none() =>
            {
                self.esc_at = None;
                self.on_empty_esc(draft.agent)
            }
            None => Vec::new(),
        }
    }

    /// `A`: sends `text` to every session in row `group`, as
    /// `send_prompt` does to one.
    fn send_to_group(&mut self, group: &str, text: &str) -> Vec<Effect> {
        let members: Vec<AgentId> = self
            .agents_in_order()
            .iter()
            .filter(|a| a.row() == group)
            .map(|a| a.id.clone())
            .collect();
        let n = members.len();
        // A message to them all is not one to go back to with Tab.
        let messaged = self.messaged.clone();
        let effects = members
            .into_iter()
            .flat_map(|agent| self.send_prompt(agent, text.to_string()))
            .collect();
        self.messaged = messaged;
        self.set_status(format!(
            "Sent to the {n} sessions in {group}, each once idle"
        ));
        effects
    }

    /// Sends a message typed on the empty screen now if the agent is at its
    /// prompt, or once it is. A second message for the same agent joins the
    /// one waiting, so both arrive as one.
    /// Keys `1` to `9`: sends saved reply `key` to `agent`.
    pub(crate) fn send_saved(&mut self, agent: AgentId, key: char) -> Vec<Effect> {
        let n = key.to_digit(10).unwrap_or(0) as usize;
        match n.checked_sub(1).and_then(|i| self.config.replies.get(i)) {
            Some(text) => {
                let text = text.clone();
                self.send_prompt(agent, text)
            }
            None => {
                self.set_status(format!(
                    "No saved reply {n}: add it to replies in aq's config.toml"
                ));
                Vec::new()
            }
        }
    }

    pub(crate) fn send_prompt(&mut self, agent: AgentId, text: String) -> Vec<Effect> {
        self.note_messaged(&agent);
        // Any message to the session answers what it asked.
        self.drop_questions(false, |a| *a == agent);
        let name = self.window_name(&agent);
        if let Some(waiting) = self.prompts.get_mut(&agent) {
            waiting.push_str("\n\n");
            waiting.push_str(&text);
            self.set_status(format!("Added to the message waiting for {name}"));
            return Vec::new();
        }
        if self.at_prompt(&agent) {
            self.set_status(format!("Sent to {name}"));
            return vec![Effect::Send {
                agent,
                text,
                card: None,
            }];
        }
        // Say what it waits on: only some of it is yours to fix.
        let status = if self.prompt_has_text(&agent) {
            format!("Queued: {name} has text typed in its box. Clear it there and this is sent")
        } else if self.prompt_hidden(&agent) {
            format!(
                "Queued: {name}'s input box is hidden, perhaps by a /btw panel. Close it there and this is sent"
            )
        } else {
            format!("Queued: will send to {name} when it is idle")
        };
        self.prompts.insert(agent, text);
        self.set_status(status);
        Vec::new()
    }

    /// Whether a message typed on the empty screen waits for this agent.
    pub fn prompt_waiting(&self, agent: &AgentId) -> bool {
        self.prompts.contains_key(agent)
    }

    /// Ctrl-d/u half a page and Ctrl-f/b a whole page down or up, as that
    /// many j or k, on a card or the help page. `None` for any other key.
    fn on_page_key(&mut self, key: KeyEvent) -> Option<Vec<Effect>> {
        let KeyCode::Char(c @ ('d' | 'u' | 'f' | 'b')) = key.code else {
            return None;
        };
        if self.overlay.is_none()
            && self.queue.current().is_none()
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            let page = self.live_page();
            let n = if matches!(c, 'd' | 'u') {
                page / 2
            } else {
                page
            };
            return Some(self.scroll_live(matches!(c, 'u' | 'b'), n));
        }
        let on_page = match &self.overlay {
            None => self.queue.current().is_some(),
            Some(o) => matches!(o, Overlay::Help { .. }),
        };
        if !key.modifiers.contains(KeyModifiers::CONTROL) || !on_page {
            return None;
        }
        let rows = self
            .screen
            .map_or(20, |s| {
                let (held, gist_max) = match self.queue.current().map(|c| &c.kind) {
                    Some(CardKind::Permission(pc)) => (pc.held.is_some(), pc.gist_max()),
                    _ => (false, crate::permission::GIST_ROWS),
                };
                crate::permission::body_size(s, held, gist_max).1
            })
            .max(2);
        let n = if matches!(c, 'd' | 'u') {
            rows / 2
        } else {
            rows
        };
        let step = KeyEvent::from(KeyCode::Char(if matches!(c, 'd' | 'f') {
            'j'
        } else {
            'k'
        }));
        Some((0..n).flat_map(|_| self.on_key(step)).collect())
    }

    /// Rows the live view moves for a page: most of its height.
    fn live_page(&self) -> usize {
        self.screen.map_or(20, |(_, h)| h as usize / 2).max(2)
    }

    /// Scrolls the live view `n` rows. Up from the screen goes into the
    /// conversation, read from the transcript; down past its end goes back
    /// to the screen.
    fn scroll_live(&mut self, up: bool, n: usize) -> Vec<Effect> {
        // The tour's sessions have a screen and no conversation behind it.
        if !self.practice_agents.is_empty() {
            return Vec::new();
        }
        if !up {
            self.live_scroll = self.live_scroll.saturating_sub(n);
            return Vec::new();
        }
        if self.live_scroll == 0 {
            // The first step up shows the conversation's latest rows.
            self.live_scroll = 1;
            if n < usize::MAX {
                return self.read_conversation();
            }
        }
        let screen = self.screen.map_or(80, |(w, _)| w);
        let width = crate::ui::empty::conversation_width(self, screen);
        let rows = match self.picked_conversation() {
            Some(Ok(said)) => crate::ui::empty::conversation_rows(said, width).len(),
            _ => 0,
        };
        self.live_scroll = self.live_scroll.saturating_add(n).min(rows.max(1));
        self.read_conversation()
    }

    /// Asks for the picked agent's conversation, one read at a time.
    pub(crate) fn read_conversation(&mut self) -> Vec<Effect> {
        if self.reading_conversation {
            return Vec::new();
        }
        let Some(session_id) = self.picked_agent().map(|a| a.session_id.clone()) else {
            return Vec::new();
        };
        self.reading_conversation = true;
        vec![Effect::ReadConversation { session_id }]
    }

    /// A broadcast from `wall` or `shutdown` is written over every terminal,
    /// sessions' panes too, and stays there until the session draws again.
    /// Ctrl-L has Claude Code draw at once.
    fn redraw_after_broadcast(&mut self, pane: &str, text: &Result<String, String>) -> Vec<Effect> {
        let broadcast = text
            .as_ref()
            .map(|t| crate::agents::plain_screen(t))
            .is_ok_and(|t| t.lines().any(crate::agents::is_broadcast));
        if !broadcast {
            if self.redrawn.as_deref() == Some(pane) {
                self.redrawn = None;
            }
            return Vec::new();
        }
        if self.redrawn.as_deref() == Some(pane) {
            return Vec::new();
        }
        self.redrawn = Some(pane.to_string());
        vec![Effect::Redraw {
            pane: pane.to_string(),
        }]
    }

    /// `c` on the sessions view: the picked session in a popup over aq,
    /// `command` typed in its box when the box is empty; `/mcp` manages
    /// its MCP servers.
    fn open_slash(&mut self, command: &'static str) -> Vec<Effect> {
        if !self.practice_agents.is_empty() {
            self.set_status(format!(
                "The tour's sessions are made up: {command} works on real ones"
            ));
            return Vec::new();
        }
        let Some(a) = self.picked_agent() else {
            return Vec::new();
        };
        // A working session's box is not read until the popup opens, so
        // only text aq has seen in it stops the command being typed.
        let type_it = !matches!(a.input, InputBox::Holding(_));
        let effect = Effect::SessionPopup {
            session: a.session.clone(),
            window: a.window_index,
            pane: a.id.pane.clone(),
            title: format!("{command} in {}", a.window_name),
            command,
            type_it,
        };
        if !type_it {
            self.set_status(format!(
                "Its box is not empty, so {command} is not typed in"
            ));
        }
        vec![effect]
    }

    /// The picked agent's conversation, once read.
    pub fn picked_conversation(&self) -> Option<&Result<Vec<Said>, String>> {
        let id = &self.picked_agent()?.session_id;
        self.conversation
            .as_ref()
            .filter(|(s, _)| s == id)
            .map(|(_, said)| said)
    }

    /// Where text selected on screen comes from: the messages of the card,
    /// or with no card the id of the picked session. Nothing for a screen
    /// that shows no message, such as a diff.
    pub(crate) fn selected_from(&self) -> (Vec<Said>, Option<String>) {
        if self.overlay.is_some() {
            return (Vec::new(), None);
        }
        let Some(card) = self.queue.current() else {
            return (
                Vec::new(),
                self.picked_agent().map(|a| a.session_id.clone()),
            );
        };
        let messages = match &card.kind {
            CardKind::Question(qc) => {
                let mut texts = vec![qc.text.clone()];
                if let crate::items::Items::Ready(list) = &qc.items {
                    for item in &list.items {
                        texts.extend([item.text.clone(), item.why.clone()]);
                        texts.extend(item.options.iter().cloned());
                    }
                }
                texts
            }
            CardKind::Tell(tc) => vec![tc.message.text.clone()],
            // Drawn as it came, its Markdown not read.
            CardKind::Choice(cc) => return (vec![Said::User(cc.shown_text())], None),
            _ => Vec::new(),
        };
        (messages.into_iter().map(Said::Claude).collect(), None)
    }

    /// `c` on a card: copies its links and code, and lists them to choose from.
    fn copy_from_card(&mut self) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let found = crate::copy::candidates(card);
        let project = (card.checkout.0.clone(), project_name(&card.checkout));
        self.copy_all(found, "on this card", project)
    }

    /// The text box being typed in, if any.
    fn typing_in(&self) -> Option<&TextInput> {
        use crate::workspace::Stage;
        Some(match self.overlay.as_ref()? {
            Overlay::Ask(a) => a.input.as_ref()?,
            Overlay::Comment(d) => &d.input,
            Overlay::StepReason(d) => &d.input,
            Overlay::OwnAnswer(d) => &d.input,
            Overlay::Deny(d) => &d.input,
            Overlay::QuizAnswer(d) => &d.input,
            Overlay::Prompt(d) => &d.input,
            Overlay::NewSession(d) => d.folder.as_ref().map_or(&d.input, |f| &f.input),
            Overlay::Workspace(d) => match &d.stage {
                Stage::Folder(f) => &f.input,
                _ => return None,
            },
            Overlay::PrFinder(f) => &f.filter,
            Overlay::PrSubmit { input, .. } => input,
            Overlay::Command(input) => input,
            _ => return None,
        })
    }

    fn typing_in_mut(&mut self) -> Option<&mut TextInput> {
        use crate::workspace::Stage;
        Some(match self.overlay.as_mut()? {
            Overlay::Ask(a) => a.input.as_mut()?,
            Overlay::Comment(d) => &mut d.input,
            Overlay::StepReason(d) => &mut d.input,
            Overlay::OwnAnswer(d) => &mut d.input,
            Overlay::Deny(d) => &mut d.input,
            Overlay::QuizAnswer(d) => &mut d.input,
            Overlay::Prompt(d) => &mut d.input,
            Overlay::NewSession(d) => d.folder.as_mut().map_or(&mut d.input, |f| &mut f.input),
            Overlay::Workspace(d) => match &mut d.stage {
                Stage::Folder(f) => &mut f.input,
                _ => return None,
            },
            Overlay::PrFinder(f) => &mut f.filter,
            Overlay::PrSubmit { input, .. } => input,
            Overlay::Command(input) => input,
            _ => return None,
        })
    }

    /// The box being typed in when it takes words for someone to read: not
    /// a folder or a filter, which `typed` does not keep.
    fn message_box(&self) -> Option<&TextInput> {
        match self.overlay.as_ref()? {
            Overlay::PrFinder(_) | Overlay::Workspace(_) | Overlay::Command(_) => None,
            Overlay::NewSession(d) if d.folder.is_some() => None,
            _ => self.typing_in(),
        }
    }

    /// Keeps `text` in `typed`, as the newest, once.
    fn remember_typed(&mut self, text: String) {
        if text.trim().is_empty() {
            return;
        }
        self.typed.retain(|t| *t != text);
        self.typed.push(text);
        self.trim_typed();
    }

    /// Drops the oldest of `typed` past the number the settings keep.
    pub(crate) fn trim_typed(&mut self) {
        let over = self
            .typed
            .len()
            .saturating_sub(self.config.typed_kept as usize);
        self.typed.drain(..over);
        self.recall = None;
    }

    /// Ctrl-P (`back`) or Ctrl-N in a message box: the text typed before,
    /// or after, in place of what the box holds.
    fn recall_typed(&mut self, back: bool) {
        let Some(now) = self.message_box().map(TextInput::text) else {
            return;
        };
        let newest = self.typed.len();
        let to = match (self.recall.take(), back) {
            (None, true) if newest > 0 => Some((newest - 1, now)),
            (None, _) => None,
            (Some((at, kept)), true) => Some((at.saturating_sub(1), kept)),
            (Some((at, kept)), false) if at + 1 < newest => Some((at + 1, kept)),
            (Some((_, kept)), false) => {
                if let Some(input) = self.typing_in_mut() {
                    input.set_text(&kept);
                }
                self.set_status("Back to what you were typing");
                return;
            }
        };
        let Some((at, kept)) = to else {
            self.set_status(if newest == 0 {
                "Nothing typed before: text in a box is kept once the box closes"
            } else {
                "Ctrl-P brings back what you typed before"
            });
            return;
        };
        let text = self.typed[at].clone();
        if let Some(input) = self.typing_in_mut() {
            input.set_text(&text);
        }
        self.recall = Some((at, kept));
        self.set_status(format!(
            "Typed before: {} of {newest}   Ctrl-P older, Ctrl-N newer",
            newest - at
        ));
    }

    /// A paste goes into the box being typed in, as if typed: a line break
    /// is a space in a one-line box, so the paste never sends it. On a
    /// question card with no box open, it opens the reply box and goes in
    /// there. Elsewhere with no box open it is ignored, so pasted text
    /// never acts as keys.
    fn on_paste(&mut self, text: &str, at: Instant) -> Vec<Effect> {
        if self.overlay.is_none()
            && matches!(
                self.queue.current().map(|c| &c.kind),
                Some(CardKind::Question(_))
            )
        {
            self.update(Msg::Key(KeyEvent::from(KeyCode::Enter), at));
        }
        let Some(multi) = self.typing_in().map(TextInput::is_multi_line) else {
            self.set_status("Paste into a text box: nothing here takes text");
            return Vec::new();
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut effects = Vec::new();
        for c in text.trim_end().chars() {
            let code = match c {
                '\n' if multi => KeyCode::Enter,
                '\n' | '\t' => KeyCode::Char(' '),
                c if c.is_control() => continue,
                c => KeyCode::Char(c),
            };
            effects.extend(self.update(Msg::Key(KeyEvent::from(code), at)));
            // A key that closed the box ends the paste.
            if self.typing_in().is_none() {
                break;
            }
        }
        effects
    }

    /// The wheel scrolls what is under it: the live view, the help page,
    /// or the card. Boxes being typed in ignore it.
    fn on_wheel(&mut self, up: bool) -> Vec<Effect> {
        const NOTCH: usize = 3;
        let step = KeyEvent::from(KeyCode::Char(if up { 'k' } else { 'j' }));
        match &self.overlay {
            None if self.queue.current().is_none() => self.scroll_live(up, NOTCH),
            None | Some(Overlay::Help { .. }) => {
                (0..NOTCH).flat_map(|_| self.on_key(step)).collect()
            }
            Some(_) => Vec::new(),
        }
    }

    /// Scrolls the help page, or closes it with q, Esc or F1.
    fn on_help_key(&mut self, key: KeyEvent) {
        let Some(Overlay::Help { scroll }) = &mut self.overlay else {
            return;
        };
        let last = crate::ui::help::TEXT.lines().count().saturating_sub(1) as u16;
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc | KeyCode::F(1) => self.overlay = None,
            KeyCode::Char('j') | KeyCode::Down => *scroll = (*scroll + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => *scroll = scroll.saturating_sub(1),
            KeyCode::Char('G') | KeyCode::End => *scroll = last,
            KeyCode::Char('g') | KeyCode::Home => *scroll = 0,
            KeyCode::PageDown => *scroll = (*scroll + 10).min(last),
            KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
            _ => {}
        }
    }

    /// Asks for the picked agent's screen while the empty screen shows, one
    /// capture at a time.
    pub(crate) fn capture_picked(&mut self) -> Vec<Effect> {
        if self.capturing || self.queue.current().is_some() {
            return Vec::new();
        }
        let Some(pane) = self.picked_agent().map(|a| a.id.pane.clone()) else {
            return Vec::new();
        };
        if let Some(screen) = crate::tour::practice_screen(&pane) {
            self.preview = Some(Preview {
                pane,
                text: Ok(screen.to_string()),
            });
            return Vec::new();
        }
        self.capturing = true;
        vec![Effect::CapturePane { pane }]
    }

    /// The picked agent's screen, once read: `None` until then.
    pub fn picked_preview(&self) -> Option<&Result<String, String>> {
        let pane = &self.picked_agent()?.id.pane;
        self.preview
            .as_ref()
            .filter(|p| &p.pane == pane)
            .map(|p| &p.text)
    }

    /// Sends `/create-pr` to an agent at its prompt and goes to its window,
    /// where the skill shows the draft before pushing. With no card to hold
    /// it, a busy agent gets nothing.
    fn ask_for_pr(&mut self, agent: AgentId) -> Vec<Effect> {
        let name = self.window_name(&agent);
        if !self.at_prompt(&agent) {
            self.set_status(format!(
                "{name} is busy; try p again when it is at its prompt"
            ));
            return Vec::new();
        }
        self.set_status(format!("Asked {name} to open a PR"));
        vec![
            Effect::Send {
                agent: agent.clone(),
                text: PR_COMMAND.into(),
                card: None,
            },
            Effect::GoToWindow { pane: agent.pane },
        ]
    }

    /// Opens the model choice for an agent at its prompt. `/model` is a
    /// command typed at the prompt, so a busy agent cannot take it.
    fn open_model(&mut self, agent: AgentId) {
        if self.at_prompt(&agent) {
            self.overlay = Some(Overlay::Model(agent));
            return;
        }
        let name = self.window_name(&agent);
        self.set_status(format!(
            "{name} is busy; try m again when it is at its prompt"
        ));
    }

    /// A model's key sends `/model` with its alias; q or Esc changes nothing.
    fn on_model_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Model(agent)) = &self.overlay else {
            return Vec::new();
        };
        let agent = agent.clone();
        let picked = match key.code {
            KeyCode::Char('q') | KeyCode::Esc => None,
            KeyCode::Char(c) => match MODELS.iter().find(|(k, _)| *k == c) {
                Some((_, model)) => Some(*model),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        self.overlay = None;
        let Some(model) = picked else {
            return Vec::new();
        };
        let name = self.window_name(&agent);
        self.set_status(format!("Switched {name} to {model}"));
        vec![Effect::SwitchModel { agent, model }]
    }

    /// `F`: the agent picker for the card's session, or with no card the
    /// picked one.
    fn open_handoff(&mut self) -> Vec<Effect> {
        if !self.practice_agents.is_empty() {
            return Vec::new();
        }
        let id = match self.queue.current() {
            Some(card) => Some(card.agent.clone()),
            None => self.picked_agent().map(|a| a.id.clone()),
        };
        match id.filter(|id| self.agent(id).is_some()) {
            Some(id) => self.overlay = Some(Overlay::Handoff(id)),
            None => self.set_status("No running session to hand over"),
        }
        Vec::new()
    }

    /// An agent's key opens the session's work in it; q or Esc does nothing.
    fn on_handoff_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Handoff(id)) = &self.overlay else {
            return Vec::new();
        };
        let id = id.clone();
        let to = match key.code {
            KeyCode::Char('q') | KeyCode::Esc => None,
            KeyCode::Char(c) => match AgentKind::ALL.into_iter().find(|a| a.handoff_key() == c) {
                Some(to) => Some(to),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        self.overlay = None;
        let Some(to) = to else {
            return Vec::new();
        };
        let Some(a) = self.agent(&id) else {
            self.set_status("That session is no longer running");
            return Vec::new();
        };
        let from = crate::persist::OpenSession {
            tmux_session: a.session.clone(),
            group: a.group.clone(),
            window: a.window_name.clone(),
            dir: a.cwd.clone(),
            session_id: a.session_id.clone(),
            agent: a.kind,
        };
        self.set_status(format!("Opening {} in {}", from.window, to.product()));
        vec![Effect::Handoff { from, to }]
    }

    /// A mode's key presses Shift+Tab in the session until it is on; q or
    /// Esc changes nothing.
    fn on_permission_mode_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::PermissionMode(agent)) = &self.overlay else {
            return Vec::new();
        };
        let agent = agent.clone();
        let picked = match key.code {
            KeyCode::Char('q') | KeyCode::Esc => None,
            KeyCode::Char(c) => match PERMISSION_KEYS.iter().find(|(k, _)| *k == c) {
                Some((_, mode)) => Some(*mode),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        self.overlay = None;
        let Some(mode) = picked else {
            return Vec::new();
        };
        let name = self.window_name(&agent);
        self.set_status(format!("Switching {name} to {mode} mode"));
        vec![Effect::SetPermissionMode { agent, mode }]
    }

    /// With the activity log on, a line for a key pressed on a real card,
    /// unless one for the same card was written under a minute ago.
    fn log_activity(&mut self, msg: &Msg) -> Option<Effect> {
        if !self.config.activity_log {
            return None;
        }
        let Msg::Key(key, t) = msg else {
            return None;
        };
        if key.kind == KeyEventKind::Release {
            return None;
        }
        let card = self.queue.current()?;
        if crate::tour::is_practice(card) {
            return None;
        }
        if let Some((id, last)) = self.activity_at
            && id == card.id
            && t.saturating_duration_since(last) < crate::activity::EVERY
        {
            return None;
        }
        self.activity_at = Some((card.id, *t));
        let pr = self.pr_reviews.get(&card.checkout.0);
        Some(Effect::LogActivity(crate::activity::entry(card, pr)))
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        // The user's own doing: a key, or the send a key started landing.
        let by_user = matches!(msg, Msg::Key(..) | Msg::SendDone { .. });
        let at = match &msg {
            Msg::Key(_, t)
            | Msg::Tick(t)
            | Msg::ReadTick(t)
            | Msg::PreTool { at: t, .. }
            | Msg::Focus(_, t)
            | Msg::Ipc { now: t, .. } => Some(*t),
            _ => None,
        };
        if let Some(t) = at {
            self.now = Some(t);
            if let Some(Shown { at: at @ None, .. }) = &mut self.shown {
                *at = Some(t);
            }
            self.expire_step_decisions(t);
        }
        self.note_presence(&msg);
        let was_on = matches!(msg, Msg::Key(..))
            .then(|| self.queue.current().map(|c| c.id))
            .flatten();
        // Before the key acts, so it is logged for the card it was pressed on.
        let logged = self.log_activity(&msg);
        let mut effects = self.handle(msg);
        effects.extend(logged);
        effects.extend(self.release_held());
        effects.extend(self.stop_checks());
        effects.extend(self.release_peers());
        // A trust question waits for any box open when it came to close.
        if self.overlay.is_none() && !self.pending_trust.is_empty() {
            self.overlay = Some(Overlay::Trust);
        }
        // A review or quiz card for a checkout means the saves for it are
        // done with; other cards (a permission, a step) say nothing of them.
        if !self.unclaimed.is_empty() {
            let checkouts: Vec<PathBuf> = self
                .queue
                .iter()
                .filter(|c| matches!(c.kind, CardKind::Review(_) | CardKind::Quiz(_)))
                .map(|c| c.checkout.0.clone())
                .collect();
            for c in checkouts {
                self.unclaimed.forget(&c);
            }
        }
        self.queue.pin();
        let current = self.queue.current().map(|c| c.id);
        // A close question goes with its card from the front.
        if self.closing_pr.is_some() && self.closing_pr != current {
            self.closing_pr = None;
        }
        if self
            .merging_pr
            .as_ref()
            .is_some_and(|m| Some(m.card) != current)
        {
            self.merging_pr = None;
        }
        if self.shown.map(|s| s.id) != current {
            let preempted = !by_user && self.shown.is_some();
            self.shown = current.map(|id| Shown { id, at, preempted });
        }
        effects.extend(self.refresh_notices(was_on.is_some() && was_on == current));
        effects
    }

    fn handle(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Key(key, _) => self.on_key(key),
            // Only `note_presence` uses it.
            Msg::Focus(..) => Vec::new(),
            Msg::ReadTick(now) => {
                self.on_reader_tick(now);
                Vec::new()
            }
            Msg::Tick(now) => {
                self.expire_status(now);
                let mut effects = self.capture_picked();
                effects.extend(self.check_versions(now));
                if self.live_scroll > 0 {
                    // New messages keep coming while scrolled back.
                    effects.extend(self.read_conversation());
                }
                effects
            }
            Msg::Dirs(listing) => {
                self.on_dirs(listing);
                Vec::new()
            }
            Msg::Repos { asked, root, repos } => self.on_repos(asked, root, repos),
            Msg::HooksPlanned { plans, skipped } => {
                self.on_hooks_planned(plans, skipped);
                Vec::new()
            }
            Msg::TrustAsked { pane, dir } => {
                self.on_trust_asked(pane, dir);
                Vec::new()
            }
            Msg::MenuPickFailed { pane, error } => {
                self.on_menu_pick_failed(&pane, error);
                Vec::new()
            }
            Msg::LastMessage {
                agent,
                checkout,
                text,
                at,
            } => self.on_last_message(agent, checkout, text, at),
            Msg::Conversation { session_id, said } => {
                self.reading_conversation = false;
                self.conversation = Some((session_id, said));
                self.on_conversation_read()
            }
            Msg::Agents(agents) => self.on_agents(agents),
            Msg::Versions {
                versions,
                stale,
                online,
            } => self.on_versions(versions, stale, online),
            Msg::Updated(results) => self.on_updated(results),
            Msg::LoginDone {
                kind,
                provider,
                result,
            } => self.on_login_done(kind, provider, result),
            Msg::RestartFailed { window, error } => {
                self.set_status(format!("Could not restart {window}: {error}"));
                Vec::new()
            }
            Msg::Paste(text, at) => self.on_paste(&text, at),
            Msg::Wheel { up } => self.on_wheel(up),
            Msg::Mouse { kind, col, row, at } => self.on_mouse(kind, (col, row), at),
            Msg::PaneCaptured { pane, text } => {
                self.capturing = false;
                // The session just closed: its last screen stays until the
                // next list of sessions leaves it out.
                if matches!(&text, Err(e) if e.contains("can't find pane")) {
                    return Vec::new();
                }
                let effects = self.redraw_after_broadcast(&pane, &text);
                self.preview = Some(Preview { pane, text });
                effects
            }
            Msg::AgentsFailed(e) => {
                self.set_status(format!("Could not list agents: {e}"));
                Vec::new()
            }
            Msg::StateSaveFailed(e) => {
                self.set_status(format!("Could not save state: {e}"));
                self.saved = None;
                Vec::new()
            }
            Msg::EffectFailed(e) => {
                self.set_status(e);
                Vec::new()
            }
            Msg::Ipc {
                req_id,
                req:
                    HookRequest::Permission {
                        session_id,
                        cwd,
                        tool_name,
                        tool_input,
                        pane,
                    },
                checkout,
                at,
                ..
            } => self.on_permission(
                req_id,
                at,
                PermissionRequest {
                    session_id,
                    cwd,
                    tool_name,
                    tool_input,
                    pane,
                    checkout,
                },
            ),
            Msg::Ipc {
                req_id,
                req:
                    HookRequest::PreTool {
                        session_id,
                        cwd,
                        tool_name,
                        tool_input,
                        pane,
                        ..
                    },
                checkout,
                at,
                ..
            } if tool_name == crate::choice::TOOL => self.on_choice(
                req_id,
                at,
                &session_id,
                pane.as_deref(),
                checkout.unwrap_or_else(|| Checkout(cwd.into())),
                tool_input,
            ),
            Msg::Ipc {
                req_id,
                req: HookRequest::Tell { pane, to, text },
                ..
            } => {
                let (decision, mut effects) = self.on_tell(pane.as_deref(), &to, &text);
                effects.insert(0, Effect::Reply { req_id, decision });
                effects
            }
            Msg::Ipc {
                req_id,
                req: HookRequest::Tellable { pane },
                ..
            } => vec![Effect::Reply {
                req_id,
                decision: self.on_tellable(pane.as_deref()),
            }],
            Msg::Ipc {
                req_id,
                req: HookRequest::Notices { have },
                ..
            } => {
                self.watch_notices(req_id, have);
                Vec::new()
            }
            Msg::Ipc {
                req_id,
                req: HookRequest::Answer { id, answer },
                ..
            } => {
                let (decision, mut effects) = self.answer_notice(&id, answer);
                effects.push(Effect::Reply { req_id, decision });
                effects
            }
            // No card for the other kinds; nothing waits.
            Msg::Ipc { req_id, .. } => vec![Effect::Reply {
                req_id,
                decision: HookReply::NoDecision,
            }],
            Msg::Flag {
                req_id,
                req,
                checkout,
                verdict,
                at,
            } => self.on_flag(req_id, at, req, checkout, verdict),
            Msg::FlagFacts { card, result } => self.on_flag_facts(card, result),
            Msg::PreTool { req_id, edit, .. } => self.on_pre_tool(req_id, edit),
            Msg::PostTool {
                session_id,
                checkout,
                tool_name,
                tool_input,
                edited,
            } => {
                if let Some(c) = &checkout {
                    self.touched
                        .entry(session_id.clone())
                        .or_default()
                        .insert(c.clone());
                }
                self.on_post_tool(
                    &session_id,
                    checkout,
                    &tool_name,
                    &tool_input,
                    edited.as_deref(),
                )
            }
            Msg::Snapshot { req, result, at } => self.on_snapshot(req, result, at),
            Msg::Resize { width, height } => {
                // What was seen is counted in rows at the old width.
                if self.screen.is_some_and(|(w, _)| w != width) {
                    for c in self.queue.cards_mut() {
                        if let CardKind::Permission(p) = &mut c.kind {
                            p.scroll = 0;
                            p.seen = 0;
                        }
                    }
                }
                // A selection may now lie off the screen.
                if self.screen != Some((width, height)) {
                    self.selection = None;
                }
                self.screen = Some((width, height));
                Vec::new()
            }
            Msg::HookGone { req_id } => {
                self.on_hook_gone(req_id);
                Vec::new()
            }
            Msg::GrepDone { ident, result } => {
                self.on_grep_done(ident, result);
                Vec::new()
            }
            Msg::Btw {
                window,
                index,
                pane,
                result,
            } => {
                self.on_btw_result(window, index, &pane, result);
                Vec::new()
            }
            Msg::Llm(ev)
                if matches!(
                    ev.kind,
                    crate::llm::JobKind::Ask { .. } | crate::llm::JobKind::Explain { .. }
                ) =>
            {
                self.on_ask_result(ev)
            }
            Msg::Llm(ev) if matches!(ev.kind, crate::llm::JobKind::Gist { .. }) => {
                self.on_gist(ev);
                Vec::new()
            }
            Msg::Llm(ev) if matches!(ev.kind, crate::llm::JobKind::Flag { .. }) => {
                self.on_flag_llm(ev)
            }
            Msg::Llm(ev) if matches!(ev.kind, crate::llm::JobKind::FlagQuestion { .. }) => {
                self.on_flag_question_llm(ev)
            }
            Msg::LlmPartial {
                card,
                kind: crate::llm::JobKind::CardAsk { entry, .. },
                text,
            } => {
                self.on_card_ask(card, entry, Ok(text), false);
                Vec::new()
            }
            Msg::LlmPartial { .. } => Vec::new(),
            Msg::Llm(crate::llm::LlmEvent {
                card,
                kind: crate::llm::JobKind::CardAsk { entry, .. },
                result,
            }) => {
                self.on_card_ask(card, entry, result, true);
                Vec::new()
            }
            Msg::Llm(ev) if matches!(ev.kind, crate::llm::JobKind::Items { .. }) => {
                self.on_items(ev);
                Vec::new()
            }
            Msg::Llm(ev) => self.on_llm(ev),
            Msg::PeerChange {
                id,
                checkout,
                result,
            } => self.on_peer_change(id, checkout, result),
            Msg::PeerChecked { job, result, moved } => self.on_peer_checked(job, result, moved),
            Msg::PeerReviewed {
                id,
                checkout,
                result,
                moved,
            } => self.on_peer_reviewed(id, checkout, result, moved),
            Msg::ApprovalChecked { card, tree, moved } => {
                self.on_approval_checked(card, tree, moved)
            }
            Msg::QuizDiff {
                checkout,
                agent,
                from_tree,
                to_tree,
                files,
                at,
            } => self.on_quiz_diff(checkout, agent, from_tree, to_tree, files, at),
            Msg::CodeRead {
                card,
                question,
                result,
            } => self.on_code_read(card, question, result),
            Msg::SendDone { card } => self.on_send_result(card, None),
            Msg::SendFailed { card, error } => self.on_send_result(card, Some(error)),
            Msg::ReviewComputed {
                req,
                from_tree,
                to_tree,
                files,
                at,
            } => {
                self.on_review_recomputed(req.card, true);
                self.on_review_computed(req, from_tree, to_tree, files, at)
            }
            Msg::ReviewFailed { req, error } => {
                self.on_review_recomputed(req.card, false);
                self.set_status(error);
                Vec::new()
            }
            Msg::PrList(prs) => {
                self.on_pr_list(prs);
                Vec::new()
            }
            Msg::PrOpened { asked, result } => self.on_pr_opened(asked, result),
            Msg::ReviewPosted { card, result } => self.on_review_posted(card, result),
            Msg::PrRefreshed { card, result } => self.on_pr_refreshed(card, result),
        }
    }

    /// Drag to select; letting go copies what was selected. A click alone
    /// clears the selection; a double click selects a word, a triple click
    /// the line, and a drag after either goes on by words or lines.
    fn on_mouse(&mut self, kind: MouseKind, at: (u16, u16), now: Instant) -> Vec<Effect> {
        match kind {
            MouseKind::Down => {
                let clicks = match self.last_click {
                    Some((cell, then, n))
                        if cell == at && now.saturating_duration_since(then) < MULTI_CLICK =>
                    {
                        n % 3 + 1
                    }
                    _ => 1,
                };
                self.last_click = Some((at, now, clicks));
                let unit = match clicks {
                    1 => Unit::Cell,
                    2 => Unit::Word,
                    _ => Unit::Line,
                };
                self.selection = Some(Selection {
                    from: at,
                    to: at,
                    unit,
                });
            }
            MouseKind::Drag => {
                if let Some(s) = &mut self.selection {
                    s.to = at;
                }
            }
            MouseKind::Up => {
                let Some(s) = &mut self.selection else {
                    return Vec::new();
                };
                s.to = at;
                if s.from == s.to && s.unit == Unit::Cell {
                    self.selection = None;
                    return Vec::new();
                }
                let s = *s;
                self.set_status("Copied the selection".to_string());
                return vec![Effect::Copy(s)];
            }
        }
        Vec::new()
    }

    fn on_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        self.selection = None;
        let typing = self.message_box().map(TextInput::text);
        if typing.is_some()
            && key.modifiers == KeyModifiers::CONTROL
            && let KeyCode::Char(c @ ('p' | 'n')) = key.code
        {
            self.recall_typed(c == 'p');
            return Vec::new();
        }
        let kind = self.overlay.as_ref().map(std::mem::discriminant);
        let effects = if key.code == KeyCode::Char('q')
            && key.modifiers == KeyModifiers::CONTROL
            && self.overlay.is_some()
        {
            self.close_overlay()
        } else {
            self.dispatch_key(key)
        };
        // The box closed, sent or not: what it held is kept.
        if let Some(text) = typing
            && (self.message_box().is_none()
                || self.overlay.as_ref().map(std::mem::discriminant) != kind)
        {
            self.recall = None;
            self.remember_typed(text);
        }
        effects
    }

    fn dispatch_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match self.practice_step() {
            Some(step) => self.on_practice_key(key, step),
            None => self.handle_key(key),
        }
    }

    /// Ctrl-Q: closes the window open over aq, as it closes the tmux
    /// popups. Each window closes as its Esc closes it, so whatever Esc
    /// tidies up is tidied; a window whose Esc steps back is stepped back
    /// until it closes, and one Esc does not close (a question that must
    /// be answered) stays.
    fn close_overlay(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for _ in 0..4 {
            let before = self.overlay.clone();
            effects.extend(self.dispatch_key(KeyEvent::from(KeyCode::Esc)));
            if self.overlay.is_none() || self.overlay == before {
                break;
            }
        }
        effects
    }

    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        // Not over another overlay: it may hold something being typed.
        if key.code == KeyCode::F(1) && self.overlay.is_none() {
            self.overlay = Some(Overlay::Help { scroll: 0 });
            return Vec::new();
        }
        if key.code == KeyCode::F(4) && self.overlay.is_none() {
            self.open_settings();
            return Vec::new();
        }
        // Anywhere: it types nothing.
        if key.code == KeyCode::F(3) {
            self.config.show_keys = !self.config.show_keys;
            return vec![Effect::SaveConfig];
        }
        if key.code == KeyCode::F(2) && matches!(self.overlay, None | Some(Overlay::Help { .. })) {
            self.open_tour();
            return Vec::new();
        }
        if matches!(self.overlay, Some(Overlay::Tour { .. })) {
            return self.on_tour_key(key);
        }
        if let Some(effects) = self.on_page_key(key) {
            return effects;
        }
        match &self.overlay {
            Some(Overlay::Help { .. }) => {
                self.on_help_key(key);
                return Vec::new();
            }
            Some(Overlay::Prompt(_)) => return self.on_prompt_key(key),
            Some(Overlay::NewSession(_)) => return self.on_new_session_key(key),
            Some(Overlay::CloseAgent(_)) => return self.on_close_key(key),
            Some(Overlay::Trust) => return self.on_trust_key(key),
            Some(Overlay::SetupHooks { .. }) => return self.on_setup_hooks_key(key),
            Some(Overlay::Workspace(_)) => return self.on_workspace_key(key),
            Some(Overlay::Model(_)) => return self.on_model_key(key),
            Some(Overlay::Handoff(_)) => return self.on_handoff_key(key),
            Some(Overlay::Settings(_)) => return self.on_settings_key(key),
            Some(Overlay::PermissionMode(_)) => return self.on_permission_mode_key(key),
            Some(Overlay::Ask(_)) => return self.on_ask_key(key),
            Some(Overlay::Comment(_)) => {
                self.on_comment_key(key);
                return Vec::new();
            }
            Some(Overlay::StepReason(_)) => return self.on_reason_key(key),
            Some(Overlay::Deny(_)) => return self.on_deny_key(key),
            Some(Overlay::OwnAnswer(_)) => return self.on_own_answer_key(key),
            Some(Overlay::QuizAnswer(_)) => return self.on_quiz_answer_key(key),
            Some(Overlay::QuizCode { .. }) => {
                self.on_quiz_code_key(key);
                return Vec::new();
            }
            Some(Overlay::Search(_)) => {
                self.on_search_key(key);
                return Vec::new();
            }
            Some(Overlay::Stash { .. }) => {
                self.on_stash_key(key);
                return Vec::new();
            }
            Some(Overlay::Reader(_)) => return self.on_reader_key(key),
            Some(Overlay::Copy(_)) => return self.on_copy_key(key),
            Some(Overlay::PrFinder(_)) => return self.on_pr_finder_key(key),
            Some(Overlay::PrSubmit { .. }) => return self.on_pr_submit_key(key),
            Some(Overlay::Command(_)) => return self.on_command_key(key),
            _ => {}
        }
        if let Some(effects) = self.on_merge_pr_key(key) {
            return effects;
        }
        if let Some(effects) = self.on_close_pr_key(key) {
            return effects;
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('Q') => {
                self.quit = true;
                Vec::new()
            }
            KeyCode::Char('q') => {
                self.overlay = None;
                Vec::new()
            }
            KeyCode::Char('c')
                if matches!(
                    self.queue.current().map(|c| &c.kind),
                    Some(
                        CardKind::Question(_)
                            | CardKind::Tell(_)
                            | CardKind::Permission(_)
                            | CardKind::Choice(_)
                            | CardKind::Menu(_)
                            | CardKind::Login(_)
                    )
                ) =>
            {
                self.copy_from_card()
            }
            // Not on a step card, where b moves back a word.
            KeyCode::Char('b')
                if !matches!(
                    self.queue.current().map(|c| &c.kind),
                    Some(CardKind::Step(_))
                ) =>
            {
                self.open_btw();
                Vec::new()
            }
            KeyCode::Char('W') => self.ask_where_are_we(),
            KeyCode::Char('T') => self.summarise_turn(),
            KeyCode::Char('F') => self.open_handoff(),
            KeyCode::Char('!') => self.open_shell(),
            KeyCode::Char('E') => self.open_quick_session(),
            KeyCode::Char(':') if self.overlay.is_none() => {
                self.overlay = Some(Overlay::Command(TextInput::single_line()));
                Vec::new()
            }
            KeyCode::Char('N') => {
                self.open_new_here();
                Vec::new()
            }
            KeyCode::Char('O') => self.open_workspace_box(),
            // Not as the second key of `zR` on a step card.
            KeyCode::Char('R')
                if !matches!(
                    self.queue.current().map(|c| &c.kind),
                    Some(CardKind::Step(sc)) if sc.view.pending.is_some()
                ) =>
            {
                self.open_pr_finder()
            }
            KeyCode::Char('S') => {
                self.open_stash();
                Vec::new()
            }
            KeyCode::Char('M') => self.cycle_mode(),
            KeyCode::Char('f')
                if self.overlay.is_none()
                    && matches!(
                        self.queue.current().map(|c| &c.kind),
                        Some(CardKind::Review(_) | CardKind::ShellChange(_))
                    ) =>
            {
                self.config.hide_files = !self.config.hide_files;
                vec![Effect::SaveConfig]
            }
            _ if self.overlay.is_none() && self.on_stale() => self.on_stale_key(key),
            // Space, since s sends on the review board. Where several
            // options can be ticked, Space ticks one.
            KeyCode::Char(' ')
                if !matches!(
                    self.queue.current().map(|c| &c.kind),
                    Some(CardKind::Choice(cc)) if cc.multi() && self.overlay.is_none()
                ) =>
            {
                self.queue.skip();
                Vec::new()
            }
            KeyCode::Char('B') if self.overlay.is_none() => {
                // Alone in the queue, nothing on screen changes: say why.
                if self.queue.len() < 2 {
                    self.set_status("It is the only card waiting");
                } else {
                    self.queue.to_back();
                    self.set_status(format!(
                        "Moved to the back, behind {} more",
                        self.queue.len() - 1
                    ));
                }
                Vec::new()
            }
            _ if self.overlay.is_none() => match self.queue.current().map(|c| &c.kind) {
                Some(CardKind::Step(_)) => self.on_step_key(key),
                Some(CardKind::ShellChange(_)) => self.on_shell_key(key),
                Some(CardKind::Permission(_)) => self.on_permission_key(key),
                Some(CardKind::Question(_)) => self.on_question_key(key),
                Some(CardKind::Tell(_)) => self.on_tell_key(key),
                Some(CardKind::Menu(_)) => self.on_menu_key(key),
                Some(CardKind::Login(_)) => self.on_login_key(key),
                Some(CardKind::Choice(_)) => self.on_choice_key(key),
                Some(CardKind::Quiz(_)) => self.on_quiz_key(key),
                Some(CardKind::Review(_)) => self.on_review_key(key),
                None => self.on_empty_key(key),
            },
            _ => Vec::new(),
        }
    }

    /// `N`, or `:new`: a new session in the project on screen, else in aq's
    /// own folder.
    fn open_new_here(&mut self) {
        let here = self.here().map(|(dir, name, _)| (dir, name)).or_else(|| {
            let dir = std::env::current_dir().ok()?;
            let name = dir.file_name()?.to_string_lossy().into_owned();
            Some((dir, name))
        });
        if let Some((dir, name)) = here {
            self.open_new_session(dir, name);
        }
    }

    /// A key in the `:` box: Tab completes the command, Enter runs it.
    fn on_command_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Command(input)) = &mut self.overlay else {
            return Vec::new();
        };
        if key.code == KeyCode::Tab {
            if let Some(name) = crate::command::completion(&input.text()) {
                input.set_text(name);
            }
            return Vec::new();
        }
        match input.handle_key(key) {
            InputEvent::Editing => Vec::new(),
            InputEvent::Cancel => {
                self.overlay = None;
                Vec::new()
            }
            InputEvent::Submit(typed) => {
                self.overlay = None;
                match crate::command::parse(&typed) {
                    Some(command) => self.run_command(command, crate::command::argument(&typed)),
                    None if typed.trim().is_empty() => Vec::new(),
                    None => {
                        let names: Vec<&str> =
                            crate::command::COMMANDS.iter().map(|c| c.0).collect();
                        self.set_status(format!(
                            "No command :{}. There are {}",
                            typed.trim(),
                            names.join(", ")
                        ));
                        Vec::new()
                    }
                }
            }
        }
    }

    /// The session of the card on screen, or with no card the picked one.
    fn session_here(&self) -> Option<AgentId> {
        let id = match self.queue.current() {
            Some(card) => Some(card.agent.clone()),
            None => self.picked_agent().map(|a| a.id.clone()),
        };
        id.filter(|id| self.agent(id).is_some())
    }

    /// `X` or `:restart`: restarts session `id`, now if it is at its
    /// prompt, else once its turn ends.
    fn restart_session(&mut self, id: Option<AgentId>) -> Vec<Effect> {
        let Some(id) = id else {
            self.set_status("No running session to restart");
            return Vec::new();
        };
        let name = self.window_name(&id);
        let effect = self.restart(&id);
        if effect.is_some() {
            self.set_status(format!("Restarting {name}"));
        } else if self
            .agent(&id)
            .is_some_and(|a| self.restart_after_turn.contains(&a.session_id))
        {
            self.set_status(format!("{name} restarts once its turn ends"));
        }
        effect.into_iter().collect()
    }

    /// Restarts session `id` if it is at its prompt; else it restarts
    /// once its turn ends.
    fn restart(&mut self, id: &AgentId) -> Option<Effect> {
        let a = self.agent(id)?;
        if !crate::llm::valid_session_id(&a.session_id) {
            let name = a.window_name.clone();
            self.set_status(format!("aq does not know {name}'s conversation yet"));
            return None;
        }
        let session = crate::persist::OpenSession {
            tmux_session: a.session.clone(),
            group: a.group.clone(),
            window: a.window_name.clone(),
            dir: a.cwd.clone(),
            session_id: a.session_id.clone(),
            agent: a.kind,
        };
        if !self.at_prompt(id) {
            self.restart_after_turn.insert(session.session_id);
            return None;
        }
        self.restart_after_turn.remove(&session.session_id);
        self.restarted.insert(id.pane.clone(), id.clone());
        self.old_sessions.remove(id);
        Some(Effect::Restart {
            agent: id.clone(),
            session,
        })
    }

    /// `:update`: runs each installed agent's updater. The sessions left
    /// on an old program restart once it is done.
    fn update_agents(&mut self) -> Vec<Effect> {
        let kinds: Vec<AgentKind> = self.versions.iter().map(|v| v.kind).collect();
        if kinds.is_empty() {
            self.set_status("aq has not found an agent it can update yet");
            return Vec::new();
        }
        let names: Vec<&str> = kinds.iter().map(|k| k.product()).collect();
        self.set_status(format!("Updating {}…", names.join(", ")));
        vec![Effect::UpdateAgents(kinds)]
    }

    fn on_updated(&mut self, results: Vec<(AgentKind, Result<(), String>)>) -> Vec<Effect> {
        let failed: Vec<String> = results
            .iter()
            .filter_map(|(k, r)| r.as_ref().err().map(|e| format!("{}: {e}", k.product())))
            .collect();
        if failed.is_empty() {
            self.set_status("Updated; sessions on an old version restart at their prompt");
        } else {
            self.set_status(format!("Update failed for {}", failed.join("; ")));
        }
        self.restart_stale = true;
        self.versions_checked = self.now;
        vec![self.versions_effect(false)]
    }

    /// Reads the versions again when it is time to, asking npm too when
    /// that is due.
    fn check_versions(&mut self, now: Instant) -> Option<Effect> {
        // The tour's practice sessions are not real.
        if !self.practice_agents.is_empty()
            || self
                .versions_checked
                .is_some_and(|t| now.duration_since(t) < VERSIONS_EVERY)
        {
            return None;
        }
        self.versions_checked = Some(now);
        let online = self
            .registry_asked
            .is_none_or(|t| now.duration_since(t) >= REGISTRY_EVERY);
        if online {
            self.registry_asked = Some(now);
        }
        Some(self.versions_effect(online))
    }

    fn versions_effect(&self, online: bool) -> Effect {
        Effect::CheckVersions {
            agents: self.agents.iter().map(|a| (a.id.clone(), a.kind)).collect(),
            online,
        }
    }

    fn on_versions(
        &mut self,
        mut versions: Vec<crate::update::KindVersion>,
        stale: Vec<AgentId>,
        online: bool,
    ) -> Vec<Effect> {
        // Without asking npm, the newest releases last heard of stay.
        if !online {
            for v in &mut versions {
                v.latest = self
                    .versions
                    .iter()
                    .find(|o| o.kind == v.kind)
                    .and_then(|o| o.latest.clone());
            }
        }
        self.versions = versions;
        self.old_sessions = stale.into_iter().collect();
        if !std::mem::take(&mut self.restart_stale) {
            return Vec::new();
        }
        let ids: Vec<AgentId> = self.old_sessions.iter().cloned().collect();
        ids.iter().filter_map(|id| self.restart(id)).collect()
    }

    /// What the top bar says about updates: a newer release, else
    /// sessions running an older program than the one installed.
    pub fn update_notice(&self) -> Option<String> {
        if let Some(v) = self.versions.iter().find(|v| v.outdated()) {
            return Some(format!(
                "{} {} is out",
                v.kind.product(),
                v.latest.as_deref().unwrap_or_default()
            ));
        }
        let n = self.old_sessions.len();
        (n > 0).then(|| {
            format!(
                "{n} session{} on an old version",
                if n == 1 { "" } else { "s" }
            )
        })
    }

    /// Does what the command's key does.
    fn run_command(&mut self, command: crate::command::Command, argument: &str) -> Vec<Effect> {
        use crate::command::Command;
        match command {
            Command::Check => return self.set_check(argument),
            Command::Help => self.overlay = Some(Overlay::Help { scroll: 0 }),
            Command::Login => {
                let id = self.session_here();
                return self.log_in(id);
            }
            // The card's session, or with no card the picked one, as `F`.
            Command::Model => {
                let id = match self.queue.current() {
                    Some(card) => Some(card.agent.clone()),
                    None => self.picked_agent().map(|a| a.id.clone()),
                };
                match id.filter(|id| self.agent(id).is_some()) {
                    Some(id) if self.runs_claude(&id, "The model menu") => self.open_model(id),
                    Some(_) => {}
                    None => self.set_status("No running session to switch"),
                }
            }
            Command::New => self.open_new_here(),
            Command::Open => return self.open_workspace_box(),
            Command::Quit => self.quit = true,
            Command::Restart => {
                let id = self.session_here();
                return self.restart_session(id);
            }
            Command::Settings => self.open_settings(),
            Command::Tour => self.open_tour(),
            Command::Update => return self.update_agents(),
        }
        Vec::new()
    }

    /// Card `id` was answered outside aq, or its hook timed out. On screen,
    /// the card stays, marked, until a key moves on; waiting, it goes
    /// without a word.
    pub(crate) fn answered_elsewhere(&mut self, id: u64) {
        if self.stale == Some(id) {
            return;
        }
        if self.queue.current().map(|c| c.id) == Some(id) {
            self.stale = Some(id);
            self.set_status("Answered in its window or timed out: press a key to move on");
        } else {
            self.queue.remove(id);
        }
    }

    /// Whether the card on screen was answered elsewhere.
    pub fn on_stale(&self) -> bool {
        self.stale.is_some() && self.stale == self.queue.current().map(|c| c.id)
    }

    /// A key on a card answered elsewhere: moving keys still move, and any
    /// other dismisses the card without sending anything.
    fn on_stale_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Char('j' | 'k' | 'G')
            | KeyCode::Down
            | KeyCode::Up
            | KeyCode::PageDown
            | KeyCode::PageUp
            | KeyCode::Home
            | KeyCode::End => match self.queue.current().map(|c| &c.kind) {
                Some(CardKind::Permission(_)) => self.on_permission_key(key),
                Some(CardKind::Choice(_)) => self.on_choice_key(key),
                Some(CardKind::Question(_)) => self.on_question_key(key),
                _ => Vec::new(),
            },
            _ => {
                if let Some(id) = self.stale.take() {
                    self.queue.remove(id);
                }
                Vec::new()
            }
        }
    }

    /// The project in front of you: the current card's checkout, or with
    /// no card the picked session's; its name, and the session if known.
    pub(crate) fn here(&self) -> Option<(PathBuf, String, Option<&Agent>)> {
        match self.queue.current() {
            Some(card) => Some((
                card.checkout.0.clone(),
                project_name(&card.checkout),
                self.agent(&card.agent),
            )),
            None => self.picked_agent().map(|a| {
                let dir = a.checkout.as_ref().map_or(&a.cwd, |c| &c.0).clone();
                (dir, a.window_name.clone(), Some(a))
            }),
        }
    }

    /// `!`: the shell of the current card's checkout or the picked
    /// session's, in a popup, for what the agent may not run itself (sudo,
    /// a login, a command its permissions block). The shell outlives the
    /// popup. The command the session last suggested comes typed in.
    fn open_shell(&mut self) -> Vec<Effect> {
        let Some((dir, name, agent)) = self.here() else {
            return Vec::new();
        };
        let session_id = agent
            .map(|a| a.session_id.clone())
            .filter(|s| crate::llm::valid_session_id(s));
        vec![Effect::Shell {
            dir,
            title: format!("Shell in {name}"),
            session_id,
            command: None,
        }]
    }

    /// `E`: a quick, throwaway Claude session in a popup, for a small job
    /// such as writing an email.
    fn open_quick_session(&mut self) -> Vec<Effect> {
        if !self.practice_agents.is_empty() {
            self.set_status("The tour's sessions are made up: E works outside the tour");
            return Vec::new();
        }
        vec![Effect::QuickSession]
    }

    /// The next mode for the current card's project, or with no card the
    /// picked session's, so a project in vibe mode (which makes no cards)
    /// can be switched back.
    fn cycle_mode(&mut self) -> Vec<Effect> {
        let checkout = match self.queue.current() {
            Some(c) => Some(c.checkout.clone()),
            None => self.picked_agent().and_then(|a| a.checkout.clone()),
        };
        let Some(checkout) = checkout else {
            // Modes check git diffs, so only a git repo has one.
            let status = match self.picked_agent() {
                Some(a) if self.queue.current().is_none() => format!(
                    "{} is not in a git repo, so it has no mode. Run git init there to give it one",
                    a.window_name
                ),
                _ => "No project to set a mode for".to_string(),
            };
            self.set_status(status);
            return Vec::new();
        };
        let mode = match self.config.mode_for(&checkout) {
            Mode::Review => Mode::Step,
            Mode::Step => Mode::Quiz,
            Mode::Quiz => Mode::Peer,
            Mode::Peer => Mode::Vibe,
            Mode::Vibe => Mode::Review,
        };
        self.config.set_mode(&checkout, mode);
        let mut effects = vec![Effect::SaveConfig];
        effects.extend(self.leave_peer_mode(&checkout));
        // A save from the old mode would never be claimed.
        self.unclaimed.forget(&checkout.0);
        self.set_status(format!("{}: {}", project_name(&checkout), mode_label(mode)));
        match mode {
            // A fresh baseline: what changed before step mode is not a command's doing.
            Mode::Step => {
                self.forget_baseline(&checkout);
                effects.extend(self.request_snapshot(checkout, None, None));
            }
            _ => self.forget_baseline(&checkout),
        }
        effects
    }

    /// Notes, for Tab, the sessions sent a prompt since the last list:
    /// typed in their window, or sent by aq, oldest first so the latest
    /// ends up first.
    fn note_typed_in(&mut self, agents: &[Agent]) {
        let mut typed: Vec<(&String, &AgentId)> = agents
            .iter()
            .filter_map(|a| {
                let at = a.last_prompt.as_ref()?;
                let before = self.agents.iter().find(|p| p.id == a.id);
                (before.and_then(|p| p.last_prompt.as_ref()) != Some(at)).then_some((at, &a.id))
            })
            .collect();
        typed.sort();
        for (_, id) in typed {
            self.note_messaged(id);
        }
    }

    /// Keeps the list of open sessions for `state.json`. When aq starts and
    /// finds none open, it reopens last run's instead.
    fn note_open_sessions(&mut self, agents: &[Agent]) -> Option<Effect> {
        let first = !std::mem::replace(&mut self.agents_seen, true);
        if first && agents.is_empty() && !self.open_sessions.is_empty() {
            self.reopening = true;
            let n = self.open_sessions.len();
            self.set_status(format!(
                "Reopening the {n} session{} open last time",
                if n == 1 { "" } else { "s" }
            ));
            return Some(Effect::Reopen(self.open_sessions.clone()));
        }
        if self.reopening && agents.is_empty() {
            return None;
        }
        self.reopening = false;
        let mut open: Vec<&Agent> = agents
            .iter()
            .filter(|a| crate::llm::valid_session_id(&a.session_id))
            .collect();
        open.sort_by(|a, b| (&a.session, a.window_index).cmp(&(&b.session, b.window_index)));
        let mut seen = BTreeSet::new();
        open.retain(|a| seen.insert(a.session_id.clone()));
        let live: Vec<crate::persist::OpenSession> = open
            .into_iter()
            .map(|a| crate::persist::OpenSession {
                tmux_session: a.session.clone(),
                group: a.group.clone(),
                window: a.window_name.clone(),
                dir: a.cwd.clone(),
                session_id: a.session_id.clone(),
                agent: a.kind,
            })
            .collect();
        let is_live =
            |s: &crate::persist::OpenSession| live.iter().any(|l| l.session_id == s.session_id);
        // At a shutdown every session is stopped at once, and some can end
        // a moment before aq does. Several ending in one look keeps the old
        // list for a while: if aq is still here after that, they were closed.
        let ended = self.open_sessions.iter().filter(|s| !is_live(s)).count();
        if ended >= 2 && self.sessions_held.is_none() {
            self.sessions_held = self.now;
        }
        if let (Some(since), Some(now)) = (self.sessions_held, self.now) {
            if now.duration_since(since) < SHUTDOWN_GRACE {
                let new: Vec<_> = live
                    .into_iter()
                    .filter(|l| {
                        !self
                            .open_sessions
                            .iter()
                            .any(|k| k.session_id == l.session_id)
                    })
                    .collect();
                self.open_sessions.extend(new);
                return None;
            }
            self.sessions_held = None;
        }
        self.open_sessions = live;
        None
    }

    fn on_agents(&mut self, mut agents: Vec<Agent>) -> Vec<Effect> {
        self.follow_restarts(&agents);
        // A menu or dialog can hide the footer for a moment: the mode last
        // seen still holds.
        for a in agents.iter_mut().filter(|a| a.permission_mode.is_none()) {
            a.permission_mode = self
                .agents
                .iter()
                .find(|p| p.id == a.id)
                .and_then(|p| p.permission_mode);
        }
        self.note_typed_in(&agents);
        let picks = self.note_menus(&agents);
        self.note_logins(&agents);
        let reopen = self.note_open_sessions(&agents);
        let mut started: Vec<Agent> = became_waiting(&self.agents, &agents)
            .into_iter()
            .cloned()
            .collect();
        // After a restart an agent already waiting gets its card again when
        // a saved draft or quiz may belong to it.
        started.extend(
            agents
                .iter()
                .filter(|a| a.waiting && !self.agents.iter().any(|p| p.id == a.id))
                .filter(|a| a.checkout.as_ref().is_some_and(|c| self.unclaimed.has(c)))
                .cloned(),
        );
        // A session found already waiting, as all are when aq starts, may
        // be waiting on a question it asked before aq was looking.
        let found_waiting: Vec<Effect> = agents
            .iter()
            .filter(|a| a.waiting && !self.agents.iter().any(|p| p.id == a.id))
            .filter(|a| !started.iter().any(|s| s.id == a.id))
            .filter_map(read_last_message)
            .collect();
        self.agents = agents;
        let waiting: BTreeSet<AgentId> = self
            .agents
            .iter()
            .filter(|a| a.waiting)
            .map(|a| a.id.clone())
            .collect();
        self.drop_questions(true, |a| !waiting.contains(a));
        let mut effects: Vec<Effect> = started
            .iter()
            .flat_map(|a| self.on_agent_waiting(a))
            .collect();
        effects.extend(found_waiting);
        // Checkouts already in step mode at startup need a baseline too.
        let checkouts: BTreeSet<Checkout> = self
            .agents
            .iter()
            .filter_map(|a| a.checkout.clone())
            .collect();
        for checkout in checkouts {
            effects.extend(self.ensure_baseline(&checkout));
        }
        effects.extend(reopen);
        effects.extend(picks);
        let due: Vec<AgentId> = started
            .iter()
            .filter(|a| self.restart_after_turn.contains(&a.session_id))
            .map(|a| a.id.clone())
            .collect();
        effects.extend(due.iter().filter_map(|id| self.restart(id)));
        effects
    }

    /// A restarted pane's cards, and the pick, go to the agent that
    /// resumed in it.
    fn follow_restarts(&mut self, agents: &[Agent]) {
        for a in agents {
            if self
                .restarted
                .get(&a.id.pane)
                .is_none_or(|old| *old == a.id)
            {
                continue;
            }
            let Some(old) = self.restarted.remove(&a.id.pane) else {
                continue;
            };
            for card in self.queue.cards_mut().filter(|c| c.agent == old) {
                card.agent = a.id.clone();
            }
            if self.picked.as_ref() == Some(&old) {
                self.picked = Some(a.id.clone());
            }
        }
    }

    /// An agent just went from working to waiting. Review cards and quiz
    /// cards are created here, for its checkout and every other one it
    /// worked in this turn, each by its own mode.
    fn on_agent_waiting(&mut self, agent: &Agent) -> Vec<Effect> {
        let mut checkouts: Vec<Checkout> = agent.checkout.iter().cloned().collect();
        let others = self.touched.remove(&agent.session_id).unwrap_or_default();
        checkouts.extend(
            others
                .into_iter()
                .filter(|c| Some(c) != agent.checkout.as_ref()),
        );
        let mut effects: Vec<Effect> = checkouts
            .iter()
            .flat_map(|c| self.on_turn_end_in(c, agent))
            .collect();
        // Whatever the mode: a question needs its answer.
        effects.extend(read_last_message(agent));
        effects
    }

    /// What `agent`'s finished turn asks for in `checkout`, by its mode.
    fn on_turn_end_in(&mut self, checkout: &Checkout, agent: &Agent) -> Vec<Effect> {
        let from_tree = self.rounds.get(&checkout.0).map(|r| r.tree.clone());
        // A PR's checkout is there to be reviewed, whatever its mode.
        let base_ref = self.pr_base(checkout);
        let mode = match base_ref {
            Some(_) => Mode::Review,
            None => self.config.mode_for(checkout),
        };
        match mode {
            Mode::Review => vec![Effect::ComputeReview(ReviewRequest {
                checkout: checkout.clone(),
                agent: agent.id.clone(),
                from_tree,
                full_branch: false,
                card: None,
                base_ref,
            })],
            Mode::Quiz => vec![Effect::ComputeQuiz {
                checkout: checkout.clone(),
                agent: agent.id.clone(),
                from_tree,
            }],
            Mode::Step => self.on_step_turn_end(checkout, agent),
            Mode::Peer => self.on_peer_turn_end(checkout, agent),
            Mode::Vibe => Vec::new(),
        }
    }

    pub(crate) fn on_review_computed(
        &mut self,
        req: ReviewRequest,
        from_tree: String,
        to_tree: String,
        files: Vec<FileDiff>,
        at: SystemTime,
    ) -> Vec<Effect> {
        // A finished round claims its checkout's saved draft. Whatever
        // happens next (a card there already, nothing to review), older
        // saves for the checkout are done with.
        let draft = match req.card {
            Some(_) => None,
            None => self.unclaimed.take_draft(&req.checkout.0, &from_tree),
        };
        let existing = match req.card {
            Some(id) => self.queue.find_mut(|c| c.id == id),
            None => self
                .queue
                .find_mut(|c| c.checkout == req.checkout && matches!(c.kind, CardKind::Review(_))),
        };
        if let Some(card) = existing {
            // A card whose message is going out keeps the diff it shows:
            // the round it closes must be the tree the user reviewed.
            // Anything newer shows in the next round.
            if self.sending.contains_key(&card.id) {
                return Vec::new();
            }
            if let CardKind::Review(rc) = &mut card.kind {
                rc.replace_diff(from_tree, to_tree, files, req.full_branch);
            }
            card.agent = req.agent;
            return Vec::new();
        }
        // A refreshed card that has gone since, or nothing to review.
        if req.card.is_some() || files.is_empty() {
            if files.is_empty() {
                return self.on_empty_pr(&req);
            }
            return Vec::new();
        }
        let last = self.rounds.get(&req.checkout.0);
        let round = last.map_or(1, |l| l.round + 1);
        let mut comments = last.map(|l| l.comments.clone()).unwrap_or_default();
        // A saved comment goes back on its file, at the nearest line, as
        // older rounds' comments do; one whose file left the diff cannot.
        let (placed, lost): (Vec<Comment>, Vec<Comment>) = draft
            .unwrap_or_default()
            .into_iter()
            .partition(|c| files.iter().any(|f| review::file_path(f) == c.path));
        if !lost.is_empty() {
            let n = lost.len();
            let (s, its) = if n == 1 {
                ("", "its file is")
            } else {
                ("s", "their files are")
            };
            self.set_status(format!(
                "{n} saved comment{s} dropped: {its} no longer in the diff"
            ));
        }
        comments.extend(placed.into_iter().map(|c| Comment { round, ..c }));
        self.next_card_id += 1;
        self.queue.push(Card {
            id: self.next_card_id,
            checkout: req.checkout,
            agent: req.agent,
            created: at,
            kind: CardKind::Review(ReviewCard::new(
                round,
                from_tree,
                to_tree,
                files,
                comments,
                req.full_branch,
            )),
        });
        Vec::new()
    }

    fn on_review_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(card) = self.queue.current_mut() else {
            return Vec::new();
        };
        let id = card.id;
        if let Some(effects) = self.on_pr_card_key(key) {
            return effects;
        }
        if matches!(key.code, KeyCode::Char('s' | 'a')) && !self.settled(id) {
            self.too_quick("review");
            return Vec::new();
        }
        // What is sent is what the card holds when the send lands.
        if matches!(key.code, KeyCode::Char('c' | 'x' | 'r')) && self.sending.contains_key(&id) {
            self.set_status(if let Some((agent, _)) = self.held.get(&id) {
                self.queued_status(agent)
            } else {
                "Sending…"
            });
            return Vec::new();
        }
        let Some(card) = self.queue.current_mut() else {
            return Vec::new();
        };
        let CardKind::Review(rc) = &mut card.kind else {
            return Vec::new();
        };
        match review::on_key(rc, key) {
            review::Action::None => Vec::new(),
            review::Action::Status(s) => {
                self.set_status(s);
                Vec::new()
            }
            review::Action::Comment(target) => {
                self.overlay = Some(Overlay::Comment(CommentDraft {
                    card: id,
                    target,
                    input: TextInput::multi_line(),
                }));
                Vec::new()
            }
            // Once the card closes, the empty screen shows this agent.
            review::Action::Send => {
                let agent = card.agent.clone();
                self.picked = Some(agent);
                self.finish_review(false)
            }
            review::Action::Approve => {
                let agent = card.agent.clone();
                self.picked = Some(agent);
                self.approve_unchanged(id)
            }
            review::Action::ToggleFullBranch => self.toggle_full_branch(),
            review::Action::Explain(target) => self.explain_code(&target),
            review::Action::Edit(target) => vec![Effect::Edit {
                dir: card.checkout.0.clone(),
                path: target.path,
                line: target.line,
            }],
        }
    }

    fn on_comment_key(&mut self, key: KeyEvent) {
        let Some(Overlay::Comment(draft)) = &mut self.overlay else {
            return;
        };
        let body = match draft.input.handle_key(key) {
            InputEvent::Editing => return,
            InputEvent::Cancel => None,
            InputEvent::Submit(body) => Some(body),
        };
        let Some(Overlay::Comment(draft)) = self.overlay.take() else {
            return;
        };
        let Some(body) = body.filter(|b| !b.trim().is_empty()) else {
            return;
        };
        let card = self.queue.find_mut(|c| c.id == draft.card);
        if let Some(Card {
            kind: CardKind::Review(rc),
            ..
        }) = card
        {
            let t = draft.target;
            rc.comments.push(Comment {
                path: t.path,
                line: t.line,
                end_line: t.end_line,
                side: t.side,
                body: body.trim_end().to_string(),
                round: rc.round,
            });
        }
    }

    /// `a` on review card `id`: approves once its files are known to be the
    /// ones it shows. Only an approval that reaches the session needs that:
    /// with none sent, the next round shows whatever changed since.
    fn approve_unchanged(&mut self, id: u64) -> Vec<Effect> {
        let Some(card) = self.queue.current().filter(|c| c.id == id) else {
            return Vec::new();
        };
        let CardKind::Review(rc) = &card.kind else {
            return Vec::new();
        };
        let told = self.agent(&card.agent).is_some_and(|a| a.waiting);
        if !told || self.sending.contains_key(&id) || rc.moved >= MOVED_MAX {
            return self.finish_review(true);
        }
        let tree = rc.to_tree.clone();
        let effect = Effect::CheckApproval {
            card: id,
            checkout: card.checkout.clone(),
            tree: tree.clone(),
        };
        self.checking_approval = Some((id, tree));
        vec![effect]
    }

    /// The answer to `CheckApproval`: the approval goes ahead, or the card
    /// shows the files as they are now and `a` is asked for again. The
    /// answer to an older check of the same card is dropped.
    fn on_approval_checked(
        &mut self,
        id: u64,
        tree: String,
        moved: Result<bool, String>,
    ) -> Vec<Effect> {
        let asked = (id, tree);
        if self.checking_approval.as_ref() != Some(&asked) {
            return Vec::new();
        }
        self.checking_approval = None;
        let (_, tree) = asked;
        let on_card = self.overlay.is_none() && self.queue.current().is_some_and(|c| c.id == id);
        if !on_card {
            self.set_status("Not approved: you moved on before the files were checked");
            return Vec::new();
        }
        // A newer diff may have come onto the card during the check.
        let same = matches!(
            self.queue.current().map(|c| &c.kind),
            Some(CardKind::Review(rc)) if rc.to_tree == tree
        );
        match moved {
            Ok(false) if same => return self.finish_review(true),
            Ok(_) => {}
            Err(e) => {
                self.set_status(format!("Not approved: the files could not be checked: {e}"));
                return Vec::new();
            }
        }
        let Some(card) = self.queue.current_mut() else {
            return Vec::new();
        };
        let (checkout, agent) = (card.checkout.clone(), card.agent.clone());
        let CardKind::Review(rc) = &mut card.kind else {
            return Vec::new();
        };
        rc.moved += 1;
        let (full_branch, moved) = (rc.show_full_branch, rc.moved);
        let name = project_name(&checkout);
        self.set_status(if moved < MOVED_MAX {
            format!(
                "Not approved: {name} changed since this diff. It is up to date now: a approves"
            )
        } else {
            format!("Not approved: {name} keeps changing. a approves it whatever changes next")
        });
        // A second quick `a` must not approve a diff not looked at.
        self.shown = Some(Shown {
            id,
            at: self.now,
            preempted: true,
        });
        let last = self.rounds.get(&checkout.0).map(|r| r.tree.clone());
        vec![Effect::ComputeReview(ReviewRequest {
            from_tree: last.filter(|_| !full_branch),
            base_ref: self.pr_base(&checkout),
            checkout,
            agent,
            full_branch,
            card: Some(id),
        })]
    }

    /// `s` (send this round's comments) or `a` (approve). The card closes,
    /// and its snapshot becomes the start of the next round, only once the
    /// message has reached the agent (`Msg::SendDone`), or at once when
    /// nothing is sent: approving an agent that is working or gone.
    fn finish_review(&mut self, approve: bool) -> Vec<Effect> {
        self.finish_review_asking(approve, true)
    }

    /// `a` once the merge question is answered: the approval goes ahead.
    pub(crate) fn approve_review(&mut self) -> Vec<Effect> {
        self.finish_review_asking(true, false)
    }

    /// `finish_review`; with `ask_merge`, `a` on the user's own PR with no
    /// comments asks whether to merge it first.
    fn finish_review_asking(&mut self, approve: bool, ask_merge: bool) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        if !matches!(card.kind, CardKind::Review(_)) {
            return Vec::new();
        }
        let (id, dir) = (card.id, card.checkout.0.clone());
        if self.sending.contains_key(&id) {
            self.take_back(id);
            return Vec::new();
        }
        if approve {
            if ask_merge && self.asks_to_merge(id) {
                return Vec::new();
            }
            self.approving(id, &dir);
        }
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let CardKind::Review(rc) = &card.kind else {
            return Vec::new();
        };
        if !approve
            && self
                .pr_reviews
                .get(&card.checkout.0)
                .is_some_and(|pr| pr.info.mine)
        {
            return self.send_my_pr(id);
        }
        let agent = self.agent(&card.agent);
        let (text, done) = if approve {
            if !agent.is_some_and(|a| a.waiting) {
                return self.close_review(id, "Approved".into());
            }
            (APPROVE_MESSAGE.to_string(), "Approved".to_string())
        } else {
            let Some(agent) = agent else {
                self.set_status("agent gone");
                return Vec::new();
            };
            let n = rc.current_comments().count();
            if n == 0 {
                self.set_status("No comments to send; A approves");
                return Vec::new();
            }
            let s = if n == 1 { "" } else { "s" };
            (
                review::compose_message(rc),
                format!("Sent {n} comment{s} to {}", agent.window_name),
            )
        };
        let agent = card.agent.clone();
        self.send_when_ready(id, agent, text, done)
    }

    /// Sends `text` for card `id` once `agent` is at its prompt: waiting,
    /// idle, and with no permission menu open. Until then the card holds it.
    /// `done` is the status once it lands.
    pub(crate) fn send_when_ready(
        &mut self,
        id: u64,
        agent: AgentId,
        text: String,
        done: String,
    ) -> Vec<Effect> {
        self.sending.insert(id, done);
        self.note_messaged(&agent);
        if self.at_prompt(&agent) {
            self.set_status("Sending");
            return vec![Effect::Send {
                agent,
                text,
                card: Some(id),
            }];
        }
        self.set_status(self.queued_status(&agent));
        self.held.insert(id, (agent, text));
        Vec::new()
    }

    /// What a card says while its message is held for `agent`.
    pub fn queued_status(&self, agent: &AgentId) -> &'static str {
        let asked = self.queue.iter().any(|c| {
            &c.agent == agent
                && matches!(
                    c.kind,
                    CardKind::Permission(_) | CardKind::Choice(_) | CardKind::Menu(_)
                )
        });
        if asked {
            QUEUED_ASKED
        } else if self.prompt_has_text(agent) {
            QUEUED_TYPED
        } else if self.prompt_hidden(agent) {
            QUEUED_HIDDEN
        } else {
            QUEUED_STATUS
        }
    }

    /// Whether the agent's turn is over but its input box was not found on
    /// its screen, so nothing can be sent until what covers it goes. Claude
    /// calling it idle is enough to send without the box.
    fn prompt_hidden(&self, id: &AgentId) -> bool {
        self.agent(id).is_some_and(|a| {
            a.waiting && a.input == InputBox::Unseen && a.status != AgentStatus::Idle
        })
    }

    /// The sending key again on card `id`: a held message is taken back,
    /// and the card is as it was before the first press. One already on
    /// its way to the agent is not stopped.
    pub(crate) fn take_back(&mut self, id: u64) {
        if self.held.remove(&id).is_some() {
            self.sending.remove(&id);
            self.set_status("Taken back: nothing was sent");
        } else {
            self.set_status("Still sending");
        }
    }

    /// Whether text pasted into the agent's pane reaches its prompt as the
    /// whole message. An empty input box on screen is enough, even while
    /// Claude reports busy with a background job; text left typed in the box
    /// is never pasted onto. Unread, Claude's own idle is the test.
    pub(crate) fn at_prompt(&self, id: &AgentId) -> bool {
        let menu_open = self
            .queue
            .iter()
            .any(|c| matches!(c.kind, CardKind::Permission(_)) && &c.agent == id);
        !menu_open
            && self.agent(id).is_some_and(|a| {
                let idle = a.status == AgentStatus::Idle;
                match a.input {
                    // A session that has not had a turn yet is not
                    // "waiting", but idle with an empty box it is there.
                    InputBox::Empty => a.waiting || idle,
                    InputBox::Holding(_) => false,
                    InputBox::Unseen => a.waiting && idle,
                }
            })
    }

    /// Whether the agent's input box holds text typed and not sent.
    pub fn prompt_has_text(&self, id: &AgentId) -> bool {
        self.agent(id)
            .is_some_and(|a| matches!(a.input, InputBox::Holding(_)))
    }

    /// Sends the held messages whose agent is at its prompt now. A message
    /// whose card or agent has gone is dropped, its card kept. Messages typed
    /// on the empty screen go the same way.
    fn release_held(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        let agents: Vec<AgentId> = self.prompts.keys().cloned().collect();
        for agent in agents {
            if self.agent(&agent).is_none() {
                self.prompts.remove(&agent);
                self.set_status("Could not send the message: agent gone");
            } else if self.at_prompt(&agent) {
                let text = self.prompts.remove(&agent).expect("waiting");
                self.set_status("Sending the queued message");
                effects.push(Effect::Send {
                    agent,
                    text,
                    card: None,
                });
            }
        }
        let ids: Vec<u64> = self.held.keys().copied().collect();
        for id in ids {
            let agent = &self.held[&id].0;
            let card_gone = !self.queue.iter().any(|c| c.id == id);
            let agent_gone = self.agent(agent).is_none();
            if card_gone || agent_gone {
                self.held.remove(&id);
                self.sending.remove(&id);
                if !card_gone {
                    self.set_status("Could not send: agent gone");
                }
            } else if self.at_prompt(agent) {
                let (agent, text) = self.held.remove(&id).expect("held");
                self.set_status("Sending");
                effects.push(Effect::Send {
                    agent,
                    text,
                    card: Some(id),
                });
            }
        }
        effects
    }

    fn on_send_result(&mut self, card: u64, error: Option<String>) -> Vec<Effect> {
        if let Some(effects) = self.on_peer_sent(card, error.as_deref()) {
            return effects;
        }
        let Some(done) = self.sending.remove(&card) else {
            return Vec::new();
        };
        // What was sent answers the session, whatever it had asked.
        let agent = self
            .queue
            .iter()
            .find(|c| c.id == card)
            .map(|c| c.agent.clone());
        if let (Some(agent), None) = (agent, &error) {
            self.drop_questions(false, |a| *a == agent);
        }
        let kind = self.queue.iter().find(|c| c.id == card).map(|c| &c.kind);
        let (shell, quiz) = (
            matches!(kind, Some(CardKind::ShellChange(_))),
            matches!(kind, Some(CardKind::Quiz(_))),
        );
        match error {
            None if shell => {
                self.queue.remove(card);
                self.set_status(done);
                Vec::new()
            }
            None if quiz => self.close_quiz(card, done),
            None => self.close_review(card, done),
            Some(e) => {
                self.set_status(e);
                Vec::new()
            }
        }
    }

    /// Removes review card `id` and records its round.
    pub(crate) fn close_review(&mut self, id: u64, status: String) -> Vec<Effect> {
        let Some(Card {
            checkout,
            kind: CardKind::Review(rc),
            ..
        }) = self.queue.remove(id)
        else {
            return Vec::new();
        };
        // Only this round's comments show in the next; older ones go.
        let comments = rc.current_comments().cloned().collect();
        self.rounds.insert(
            checkout.0.clone(),
            LastRound {
                tree: rc.to_tree,
                round: rc.round,
                comments,
            },
        );
        self.set_status(status.clone());
        self.on_review_closed(id, &checkout.0, &status)
    }

    fn toggle_full_branch(&mut self) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let CardKind::Review(rc) = &card.kind else {
            return Vec::new();
        };
        let Some(last) = self.rounds.get(&card.checkout.0) else {
            self.set_status("Round 1 already shows the whole branch");
            return Vec::new();
        };
        let full_branch = !rc.show_full_branch;
        let req = ReviewRequest {
            checkout: card.checkout.clone(),
            agent: card.agent.clone(),
            from_tree: (!full_branch).then(|| last.tree.clone()),
            full_branch,
            card: Some(card.id),
            base_ref: self.pr_base(&card.checkout),
        };
        self.set_status(if full_branch {
            "Loading the whole branch diff"
        } else {
            "Loading changes since the last round"
        });
        vec![Effect::ComputeReview(req)]
    }
}

/// Agents in `next` that were known and not waiting in `prev`, and are waiting now.
/// An agent first seen already waiting is not a transition.
pub fn became_waiting<'a>(prev: &[Agent], next: &'a [Agent]) -> Vec<&'a Agent> {
    next.iter()
        .filter(|a| a.waiting)
        .filter(|a| prev.iter().any(|p| p.id == a.id && !p.waiting))
        .collect()
}

/// Warning for a card whose checkout has more than one agent in it.
pub fn shared_checkout_warning(card: &Card, agents: &[Agent]) -> Option<String> {
    let windows: Vec<&str> = agents
        .iter()
        .filter(|a| a.checkout.as_ref() == Some(&card.checkout))
        .map(|a| a.window_name.as_str())
        .collect();
    let [rest @ .., last] = windows.as_slice() else {
        return None;
    };
    if rest.is_empty() {
        return None;
    }
    Some(format!(
        "shared checkout: diff may mix work from windows {} and {last}",
        rest.join(", ")
    ))
}

/// Asks for the message `agent` ended its turn with, when its session can
/// be found.
fn read_last_message(agent: &Agent) -> Option<Effect> {
    crate::llm::valid_session_id(&agent.session_id).then(|| Effect::ReadLastMessage {
        agent: agent.id.clone(),
        session_id: agent.session_id.clone(),
        checkout: agent
            .checkout
            .clone()
            .unwrap_or_else(|| Checkout(agent.cwd.clone())),
    })
}

pub fn project_name(checkout: &Checkout) -> String {
    checkout.0.file_name().map_or_else(
        || checkout.0.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Review => "review board",
        Mode::Step => "step by step",
        Mode::Quiz => "quiz",
        Mode::Peer => "peer: a second model reviews",
        Mode::Vibe => "vibe: nothing checked",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::agents::AgentStatus;
    use crate::model::{CardKind, ReviewCard};
    use crate::queue::tests::card;
    use crate::theme::builtin_themes;

    pub(crate) fn agent(
        pane: &str,
        window: u32,
        name: &str,
        checkout: &str,
        waiting: bool,
    ) -> Agent {
        Agent {
            id: AgentId {
                pane: pane.into(),
                pid: window * 100,
            },
            kind: crate::model::AgentKind::Claude,
            session: "main".into(),
            group: String::new(),
            window_index: window,
            window_name: name.into(),
            cwd: PathBuf::from(checkout),
            checkout: Some(Checkout(checkout.into())),
            session_id: format!("s{window}"),
            status: if waiting {
                AgentStatus::Idle
            } else {
                AgentStatus::Busy
            },
            waiting,
            permission_mode: None,
            suggestion: None,
            last_prompt: None,
            menu: None,
            login: None,
            input: InputBox::Unseen,
        }
    }

    pub(crate) fn app() -> App {
        App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        )
    }

    pub(crate) fn key(c: char) -> Msg {
        Msg::Key(KeyEvent::from(KeyCode::Char(c)), Instant::now())
    }

    #[test]
    fn waiting_transition_detected_once_per_transition() {
        let states = [false, true, true, false, true, true];
        let mut prev: Vec<Agent> = Vec::new();
        let mut hits = Vec::new();
        for (i, w) in states.into_iter().enumerate() {
            let next = vec![
                agent("%1", 1, "api", "/a", w),
                agent("%2", 2, "web", "/b", false),
            ];
            for a in became_waiting(&prev, &next) {
                hits.push((i, a.id.pane.clone()));
            }
            prev = next;
        }
        assert_eq!(hits, [(1, "%1".to_string()), (4, "%1".to_string())]);
    }

    #[test]
    fn agent_first_seen_waiting_is_not_a_transition() {
        let next = vec![agent("%1", 1, "api", "/a", true)];
        assert!(became_waiting(&[], &next).is_empty());
    }

    #[test]
    fn update_keeps_latest_agents() {
        let mut a = app();
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        assert!(a.agents[0].waiting);
    }

    #[test]
    fn agents_failure_shows_and_keeps_list() {
        let mut a = app();
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        a.update(Msg::AgentsFailed("tmux not found".into()));
        assert_eq!(
            a.status_text(),
            Some("Could not list agents: tmux not found")
        );
        assert_eq!(a.agents.len(), 1);
    }

    #[test]
    fn effect_failure_shows() {
        let mut a = app();
        a.update(Msg::EffectFailed("Could not send: pane gone".into()));
        assert_eq!(a.status_text(), Some("Could not send: pane gone"));
    }

    #[test]
    fn status_expires_five_seconds_after_first_tick() {
        let mut a = app();
        let t0 = Instant::now();
        a.set_status("Saved");
        a.update(Msg::Tick(t0));
        a.update(Msg::Tick(t0 + Duration::from_millis(4900)));
        assert!(a.status_text().is_some());
        a.update(Msg::Tick(t0 + Duration::from_secs(5)));
        assert_eq!(a.status_text(), None);
        // A new message starts its own five seconds.
        a.set_status("Saved");
        a.update(Msg::Tick(t0 + Duration::from_secs(9)));
        assert!(a.status_text().is_some());
        a.update(Msg::Tick(t0 + Duration::from_secs(14)));
        assert_eq!(a.status_text(), None);
    }

    #[test]
    fn hook_request_gets_no_decision_for_now() {
        let mut a = app();
        let req = HookRequest::PostTool {
            session_id: "s1".into(),
            cwd: "/a".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::Value::Null,
        };
        assert_eq!(
            a.update(Msg::Ipc {
                checkout: None,
                req_id: 7,
                req,
                at: SystemTime::UNIX_EPOCH,
                now: Instant::now(),
            }),
            [Effect::Reply {
                req_id: 7,
                decision: HookReply::NoDecision,
            }]
        );
    }

    #[test]
    fn starts_on_configured_theme() {
        let cfg = Config {
            theme: "gruvbox-dark".into(),
            ..Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            }
        };
        assert_eq!(App::new(cfg, builtin_themes()).theme().name, "gruvbox-dark");
    }

    #[test]
    fn mode_key_cycles_current_checkout() {
        let mut a = app();
        assert!(a.update(key('M')).is_empty());
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 0));
        let ck = Checkout("/a".into());
        // Entering step mode also takes the baseline tree for shell changes.
        assert_eq!(
            a.update(key('M')),
            [
                Effect::SaveConfig,
                Effect::Snapshot(SnapshotRequest {
                    checkout: ck.clone(),
                    from: None,
                    from_guard: None,
                    command: None,
                    approved: None,
                })
            ]
        );
        assert_eq!(a.config.mode_for(&ck), Mode::Step);
        a.update(key('M'));
        assert_eq!(a.config.mode_for(&ck), Mode::Quiz);
        a.update(key('M'));
        assert_eq!(a.config.mode_for(&ck), Mode::Peer);
        a.update(key('M'));
        assert_eq!(a.config.mode_for(&ck), Mode::Vibe);
        a.update(key('M'));
        assert_eq!(a.config.mode_for(&ck), Mode::Review);
    }

    #[test]
    fn mode_key_says_a_session_outside_git_has_no_mode() {
        let mut a = app();
        let mut plain = agent("%1", 1, "hackerhunt", "/h", true);
        plain.checkout = None;
        a.update(Msg::Agents(vec![plain]));
        assert!(a.update(key('M')).is_empty());
        assert_eq!(
            a.status_text(),
            Some(
                "hackerhunt is not in a git repo, so it has no mode. Run git init there to give it one"
            )
        );
    }

    #[test]
    fn ask_opens_overlay_and_q_closes_it() {
        let mut a = app();
        a.update(key('W'));
        assert_eq!(a.overlay, None, "nothing to ask about without a card");
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 0));
        a.update(key('W'));
        assert!(matches!(a.overlay, Some(Overlay::Ask(_))));
        a.update(Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now()));
        assert_eq!(a.overlay, None);
        assert!(!a.quit);
        a.update(key('Q'));
        assert!(a.quit);
    }

    #[test]
    fn skip_key_skips() {
        let mut a = app();
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 10));
        a.queue
            .push(card(2, "/b", CardKind::Review(ReviewCard::default()), 5));
        a.update(key(' '));
        assert_eq!(a.queue.current().unwrap().id, 2);
    }

    #[test]
    fn b_sends_the_card_to_the_back_of_the_queue() {
        let mut a = app();
        a.queue
            .push(card(9, "/z", CardKind::Review(ReviewCard::default()), 1));
        a.update(key('B'));
        assert_eq!(a.status_text(), Some("It is the only card waiting"));
        a.queue.remove(9);
        a.queue
            .push(card(1, "/a", CardKind::Permission(Default::default()), 10));
        a.queue
            .push(card(2, "/b", CardKind::Review(ReviewCard::default()), 5));
        a.update(key(' '));
        assert_eq!(a.queue.current().unwrap().id, 1, "Space keeps it first");
        a.update(key('B'));
        assert_eq!(a.queue.current().unwrap().id, 2);
        assert_eq!(a.status_text(), Some("Moved to the back, behind 1 more"));
        // A question card too.
        a.queue.push(card(
            3,
            "/c",
            CardKind::Question(crate::question::QuestionCard {
                text: "ok?".into(),
                scroll: 0,
                flag: Default::default(),
                items: Default::default(),
            }),
            20,
        ));
        a.queue.pin();
        assert_eq!(a.queue.current().unwrap().id, 2);
        a.update(key('B'));
        a.queue.pin();
        a.update(key('B'));
        assert_eq!(a.queue.current().unwrap().id, 1);
    }

    pub(crate) fn ctrl(c: char) -> Msg {
        Msg::Key(
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
            Instant::now(),
        )
    }

    pub(crate) fn typed(a: &mut App, s: &str) {
        for c in s.chars() {
            a.update(key(c));
        }
    }

    /// A finished turn's effects without the read of its last message,
    /// which every turn asks for.
    pub(crate) fn turn_end(a: &mut App, agents: Vec<Agent>) -> Vec<Effect> {
        let mut effects = a.update(Msg::Agents(agents));
        effects.retain(|e| !matches!(e, Effect::ReadLastMessage { .. }));
        effects
    }

    /// The effect the agent finishing in `/a` asks for.
    pub(crate) fn finish_round(a: &mut App) -> ReviewRequest {
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        let effects = turn_end(a, vec![agent("%1", 1, "api", "/a", true)]);
        let [Effect::ComputeReview(req)] = effects.as_slice() else {
            panic!("expected one ComputeReview, got {effects:?}");
        };
        req.clone()
    }

    pub(crate) fn computed(req: ReviewRequest, from: &str, to: &str, files: Vec<FileDiff>) -> Msg {
        Msg::ReviewComputed {
            req,
            from_tree: from.into(),
            to_tree: to.into(),
            files,
            at: SystemTime::UNIX_EPOCH,
        }
    }

    pub(crate) fn fixture_files() -> Vec<FileDiff> {
        crate::git::parse_unified(crate::review::tests::FIXTURE.as_bytes())
    }

    pub(crate) fn review(a: &App) -> &ReviewCard {
        match &a.queue.current().expect("a card").kind {
            CardKind::Review(rc) => rc,
            k => panic!("not a review card: {k:?}"),
        }
    }

    #[test]
    fn finished_agent_gets_review_card() {
        let mut a = app();
        let req = finish_round(&mut a);
        assert_eq!(
            req,
            ReviewRequest {
                checkout: Checkout("/a".into()),
                agent: a.agents[0].id.clone(),
                from_tree: None,
                full_branch: false,
                card: None,
                base_ref: None,
            }
        );
        assert!(a.queue.is_empty(), "no card until the diff is in");
        a.update(computed(req, "base", "t1", fixture_files()));
        let rc = review(&a);
        assert_eq!(
            (rc.round, rc.from_tree.as_str(), rc.to_tree.as_str()),
            (1, "base", "t1")
        );
        assert_eq!(a.queue.current().unwrap().agent, a.agents[0].id);
    }

    #[test]
    fn empty_diff_makes_no_card() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", Vec::new()));
        assert!(a.queue.is_empty());
    }

    #[test]
    fn quiz_checkout_computes_no_review() {
        let mut a = app();
        a.config.set_mode(&Checkout("/a".into()), Mode::Quiz);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::ComputeReview(_))),
            "{effects:?}"
        );
    }

    #[test]
    fn comment_then_send() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(key('c'));
        assert!(matches!(a.overlay, Some(Overlay::Comment(_))));
        typed(&mut a, "store down?");
        // Keys go to the comment box, so this `s` is typed, not a send.
        typed(&mut a, "s");
        a.update(ctrl('s'));
        assert_eq!(a.overlay, None);
        assert_eq!(review(&a).comments[0].body, "store down?s");
        let id = a.queue.current().unwrap().id;
        let effects = a.update(key('s'));
        assert_eq!(
            effects,
            [Effect::Send {
                agent: a.agents[0].id.clone(),
                text: "Review comments (round 1):\n\nsrc/limit.rs:40\n\
                       > let b = store.get(key).unwrap_or_default();\nstore down?s"
                    .into(),
                card: Some(id),
            }]
        );
        assert_eq!(a.queue.len(), 1, "the card waits for the send");
        assert!(a.rounds.is_empty());
        assert!(
            a.update(key('s')).is_empty(),
            "no second send while sending"
        );
        assert!(a.update(Msg::SendDone { card: id }).is_empty());
        assert!(a.queue.is_empty());
        assert_eq!(a.rounds[&PathBuf::from("/a")].tree, "t1");
        assert_eq!(a.status_text(), Some("Sent 1 comment to api"));
    }

    #[test]
    fn send_without_comments_is_refused() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        assert!(a.update(key('s')).is_empty());
        assert_eq!(a.queue.len(), 1);
    }

    #[test]
    fn send_to_gone_agent_is_refused() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(key('c'));
        typed(&mut a, "x");
        a.update(ctrl('s'));
        // The agent's window closed.
        a.update(Msg::Agents(Vec::new()));
        let effects = a.update(key('s'));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Send { .. })),
            "{effects:?}"
        );
        assert_eq!(a.status_text(), Some("agent gone"));
        assert_eq!(a.queue.len(), 1, "the card stays");
    }

    #[test]
    fn approve_with_gone_agent_closes_without_sending() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(Msg::Agents(Vec::new()));
        assert!(a.update(key('a')).is_empty());
        assert!(a.queue.is_empty());
        assert_eq!(a.rounds[&PathBuf::from("/a")].tree, "t1");
    }

    #[test]
    fn failed_send_keeps_card_comments_and_baseline() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(key('c'));
        typed(&mut a, "keep me");
        a.update(ctrl('s'));
        let id = a.queue.current().unwrap().id;
        a.update(key('s'));
        let effects = a.update(Msg::SendFailed {
            card: id,
            error: "agent gone".into(),
        });
        assert!(effects.is_empty(), "{effects:?}");
        assert_eq!(a.status_text(), Some("agent gone"));
        assert_eq!(a.queue.len(), 1);
        assert_eq!(review(&a).comments[0].body, "keep me");
        assert_eq!(review(&a).current_comments().count(), 1);
        assert!(a.rounds.is_empty());
        // The user can try again.
        assert!(matches!(
            a.update(key('s')).as_slice(),
            [Effect::Send { .. }]
        ));
    }

    #[test]
    fn send_done_closes_card_and_records_round() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        let id = a.queue.current().unwrap().id;
        press_a(&mut a);
        assert_eq!(a.queue.len(), 1);
        assert!(a.update(Msg::SendDone { card: id }).is_empty());
        assert!(a.queue.is_empty());
        let last = &a.rounds[&PathBuf::from("/a")];
        assert_eq!((last.tree.as_str(), last.round), ("t1", 1));
        assert_eq!(a.status_text(), Some("Approved"));
    }

    #[test]
    fn approve_sends_only_to_waiting_agent() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req.clone(), "base", "t1", fixture_files()));
        let id = a.queue.current().unwrap().id;
        assert_eq!(
            press_a(&mut a),
            [Effect::Send {
                agent: a.agents[0].id.clone(),
                text: "Approved, carry on.".into(),
                card: Some(id),
            }]
        );
        assert_eq!(
            a.picked.as_ref(),
            Some(&a.agents[0].id),
            "its agent shows next"
        );
        a.update(Msg::SendDone { card: id });
        assert!(a.queue.is_empty());
        // The agent is working again by the time the user approves the next round.
        a.update(computed(req, "t1", "t2", fixture_files()));
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(a.update(key('a')).is_empty());
        assert!(a.queue.is_empty());
        assert_eq!(a.rounds[&PathBuf::from("/a")].round, 2);
    }

    #[test]
    fn round_two_uses_last_snapshot() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(key('c'));
        typed(&mut a, "first");
        a.update(ctrl('s'));
        let id = a.queue.current().unwrap().id;
        a.update(key('s'));
        a.update(Msg::SendDone { card: id });

        let req = finish_round(&mut a);
        assert_eq!(req.from_tree.as_deref(), Some("t1"));
        a.update(computed(req, "t1", "t2", fixture_files()));
        let rc = review(&a);
        assert_eq!(rc.round, 2);
        assert_eq!(rc.from_tree, "t1");
        assert_eq!(rc.comments.len(), 1, "round 1 comment shown as old");
        assert_eq!(rc.comments[0].round, 1);
        assert_eq!(rc.current_comments().count(), 0, "and not resent");

        // Round 2 has no comments of its own: round 3 shows none.
        let id = a.queue.current().unwrap().id;
        approve(&mut a);
        assert!(a.queue.iter().all(|c| c.id != id));
        let req = finish_round(&mut a);
        a.update(computed(req, "t2", "t3", fixture_files()));
        assert!(review(&a).comments.is_empty(), "round 1 comment dropped");
    }

    /// `a`, and the send (if any) succeeds.
    fn approve(a: &mut App) {
        let id = a.queue.current().unwrap().id;
        if !press_a(a).is_empty() {
            a.update(Msg::SendDone { card: id });
        }
    }

    /// `a`, with the card's files found as it shows them if aq looks.
    pub(crate) fn press_a(a: &mut App) -> Vec<Effect> {
        let effects = a.update(key('a'));
        match effects.as_slice() {
            [Effect::CheckApproval { card, tree, .. }] => {
                let (card, tree, moved) = (*card, tree.clone(), Ok(false));
                a.update(Msg::ApprovalChecked { card, tree, moved })
            }
            _ => effects,
        }
    }

    /// `a` on a review card, up to the check of its files.
    fn check_approval(a: &mut App) -> (u64, String) {
        match a.update(key('a')).as_slice() {
            [Effect::CheckApproval { card, tree, .. }] => (*card, tree.clone()),
            e => panic!("expected one CheckApproval, got {e:?}"),
        }
    }

    #[test]
    fn a_on_files_that_changed_shows_them_and_asks_again() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        for tree in ["t1", "t2"] {
            let (card, checked) = check_approval(&mut a);
            assert_eq!(checked, tree, "the files on the card");
            let (tree, moved) = (checked, Ok(true));
            let effects = a.update(Msg::ApprovalChecked { card, tree, moved });
            let [Effect::ComputeReview(req)] = effects.as_slice() else {
                panic!("expected the new diff and nothing sent, got {effects:?}");
            };
            assert_eq!(req.card, Some(card));
            assert!(a.status_text().unwrap().starts_with("Not approved: a "));
            a.update(computed(req.clone(), "base", "t2", fixture_files()));
            assert_eq!(review(&a).to_tree, "t2");
            assert!(a.update(key('a')).is_empty(), "too quick to have looked");
            // Two seconds later.
            a.shown.as_mut().unwrap().at = Instant::now().checked_sub(Duration::from_secs(2));
        }
        // Something writes there all the time: the third time it goes.
        let effects = a.update(key('a'));
        assert!(matches!(effects.as_slice(), [Effect::Send { .. }]));
    }

    #[test]
    fn a_diff_that_came_during_the_check_is_not_approved() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req.clone(), "base", "t1", fixture_files()));
        let (card, tree) = check_approval(&mut a);
        a.update(computed(req, "base", "t2", fixture_files()));
        let moved = Ok(false);
        let effects = a.update(Msg::ApprovalChecked { card, tree, moved });
        assert!(matches!(effects.as_slice(), [Effect::ComputeReview(_)]));
        assert!(a.status_text().unwrap().starts_with("Not approved"));
    }

    #[test]
    fn a_late_answer_to_an_older_check_approves_nothing() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req.clone(), "base", "t1", fixture_files()));
        let (card, older) = check_approval(&mut a);
        a.update(computed(req, "base", "t2", fixture_files()));
        let (_, newer) = check_approval(&mut a);
        let mut answer = |tree| {
            let moved = Ok(false);
            a.update(Msg::ApprovalChecked { card, tree, moved })
        };
        assert!(answer(older).is_empty());
        assert!(matches!(answer(newer).as_slice(), [Effect::Send { .. }]));
    }

    #[test]
    fn an_approval_whose_files_were_not_checked_is_not_sent() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        let (card, tree) = check_approval(&mut a);
        let moved = Err("git failed".into());
        assert!(
            a.update(Msg::ApprovalChecked { card, tree, moved })
                .is_empty()
        );
        assert!(a.status_text().unwrap().contains("git failed"));
        // A comment begun meanwhile is not lost to the approval.
        let (card, tree) = check_approval(&mut a);
        a.update(key('c'));
        let ok = || Msg::ApprovalChecked {
            card,
            tree: tree.clone(),
            moved: Ok(false),
        };
        assert!(a.update(ok()).is_empty());
        assert!(a.status_text().unwrap().starts_with("Not approved"));
        // The same answer again approves nothing either.
        a.overlay = None;
        assert!(a.update(ok()).is_empty());
        assert_eq!(a.queue.len(), 1);
    }

    fn toggle(a: &mut App) -> ReviewRequest {
        match a.update(key('r')).as_slice() {
            [Effect::ComputeReview(r)] => r.clone(),
            e => panic!("expected one ComputeReview, got {e:?}"),
        }
    }

    #[test]
    fn full_branch_toggle_recomputes_from_base() {
        let mut a = app();
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        assert!(
            a.update(key('r')).is_empty(),
            "round 1 is already the whole branch"
        );
        approve(&mut a);

        let req = finish_round(&mut a);
        a.update(computed(req, "t1", "t2", fixture_files()));
        let id = a.queue.current().unwrap().id;
        let r = toggle(&mut a);
        assert_eq!(
            (r.from_tree.as_deref(), r.full_branch, r.card),
            (None, true, Some(id))
        );
        a.update(computed(r, "base", "t3", fixture_files()));
        assert!(review(&a).show_full_branch);
        assert_eq!(review(&a).from_tree, "base");
        let r = toggle(&mut a);
        assert_eq!((r.from_tree.as_deref(), r.full_branch), (Some("t1"), false));
        // A recompute for a card closed meanwhile makes no new card.
        approve(&mut a);
        a.update(computed(r, "t1", "t4", fixture_files()));
        assert!(a.queue.is_empty());
    }

    #[test]
    fn a_key_on_a_card_answered_elsewhere_only_closes_it() {
        let mut a = app();
        let t = Instant::now();
        let ask = HookRequest::Permission {
            session_id: "s1".into(),
            cwd: "/a".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            pane: Some("%1".into()),
        };
        a.update(Msg::Ipc {
            checkout: None,
            req_id: 9,
            req: ask,
            at: SystemTime::UNIX_EPOCH,
            now: t,
        });
        // The review card queues behind the permission on screen.
        let req = finish_round(&mut a);
        a.update(computed(req, "base", "t1", fixture_files()));
        assert!(matches!(
            a.queue.current().unwrap().kind,
            CardKind::Permission(_)
        ));
        // Answered in the window: the permission stays, marked, and the
        // `a` meant for it neither approves the review nor sends anything.
        a.update(Msg::HookGone { req_id: 9 });
        a.update(Msg::Tick(t + Duration::from_millis(100)));
        assert!(a.on_stale());
        let at = |ms| {
            Msg::Key(
                KeyEvent::from(KeyCode::Char('a')),
                t + Duration::from_millis(ms),
            )
        };
        assert!(a.update(at(500)).is_empty());
        assert_eq!(a.queue.len(), 1);
        // The review card came up by the user's key: no "new card" wait.
        assert!(matches!(
            a.queue.current().unwrap().kind,
            CardKind::Review(_)
        ));
        assert!(!a.preempted());
        a.update(Msg::Tick(t + Duration::from_millis(600)));
        assert!(matches!(
            a.update(at(1000)).as_slice(),
            [Effect::CheckApproval { .. }]
        ));
    }

    /// A round-1 review card for `/a` with one comment.
    fn commented(a: &mut App) -> u64 {
        let req = finish_round(a);
        a.update(computed(req, "base", "t1", fixture_files()));
        a.update(key('c'));
        typed(a, "why?");
        a.update(ctrl('s'));
        a.queue.current().unwrap().id
    }

    #[test]
    fn a_turn_gets_a_card_for_each_checkout_it_worked_in() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.config.set_mode(&Checkout("/c".into()), Mode::Vibe);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        for c in ["/b", "/a", "/c", "/b"] {
            a.update(Msg::PostTool {
                session_id: "s1".into(),
                checkout: Some(Checkout(c.into())),
                tool_name: "Bash".into(),
                tool_input: serde_json::json!({"command": "true"}),
                edited: None,
            });
        }
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        let reviewed: Vec<&std::path::Path> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::ComputeReview(r) => Some(r.checkout.0.as_path()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reviewed,
            [std::path::Path::new("/a"), std::path::Path::new("/b")],
            "its own first, each once, none for vibe"
        );
        // The next turn starts with nothing touched.
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        let effects = turn_end(&mut a, vec![agent("%1", 1, "api", "/a", true)]);
        assert_eq!(effects.len(), 1, "{effects:?}");
    }

    #[test]
    fn vibe_mode_makes_no_card_and_m_without_a_card_leaves_it() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let ck = Checkout("/a".into());
        a.config.set_mode(&ck, Mode::Vibe);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        let effects = turn_end(&mut a, vec![agent("%1", 1, "api", "/a", true)]);
        assert!(effects.is_empty(), "nothing checked: {effects:?}");
        assert!(a.queue.is_empty());
        // No card to press M on: it goes to the picked session's project.
        assert_eq!(a.update(key('M')), [Effect::SaveConfig]);
        assert_eq!(a.config.mode_for(&ck), Mode::Review);
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(effects.is_empty());
        let effects = turn_end(&mut a, vec![agent("%1", 1, "api", "/a", true)]);
        assert!(matches!(effects.as_slice(), [Effect::ComputeReview(_)]));
    }

    #[test]
    fn sessions_open_last_time_are_reopened_when_aq_starts_with_none() {
        let mut a = app();
        a.update(Msg::Agents(vec![
            agent("%2", 2, "web", "/w/web", false),
            agent("%1", 1, "api", "/w/api", true),
        ]));
        let saved = a.saved_state().sessions;
        let names: Vec<_> = saved.iter().map(|s| s.window.as_str()).collect();
        assert_eq!(names, ["api", "web"], "in window order");
        assert_eq!(saved[0].session_id, "s1");
        assert_eq!(saved[0].tmux_session, "main");

        // The machine restarts: the next aq finds no session open.
        let mut b = app();
        b.restore(a.saved_state());
        assert_eq!(
            b.update(Msg::Agents(vec![])),
            vec![Effect::Reopen(saved.clone())]
        );
        assert!(
            b.status_text()
                .unwrap()
                .contains("Reopening the 2 sessions")
        );
        // While they start, the list is kept, and they are not reopened twice.
        assert!(b.update(Msg::Agents(vec![])).is_empty());
        assert_eq!(b.saved_state().sessions, saved);
        b.update(Msg::Agents(vec![agent("%9", 1, "api", "/w/api", true)]));
        assert_eq!(b.saved_state().sessions.len(), 1);
    }

    #[test]
    fn sessions_ending_together_are_kept_unless_aq_outlives_them() {
        let t0 = Instant::now();
        let mut a = app();
        a.update(Msg::Tick(t0));
        a.update(Msg::Agents(vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
            agent("%3", 3, "docs", "/w/docs", true),
        ]));
        // A shutdown stops two sessions a moment before aq.
        a.update(Msg::Agents(vec![agent("%3", 3, "docs", "/w/docs", true)]));
        assert_eq!(a.saved_state().sessions.len(), 3);
        a.update(Msg::Tick(t0 + SHUTDOWN_GRACE / 2));
        a.update(Msg::Agents(vec![]));
        assert_eq!(a.saved_state().sessions.len(), 3, "still kept");
        // aq is still running long after: they were closed.
        a.update(Msg::Tick(t0 + SHUTDOWN_GRACE));
        a.update(Msg::Agents(vec![]));
        assert!(a.saved_state().sessions.is_empty());
    }

    #[test]
    fn sessions_are_not_reopened_when_some_are_open_or_all_were_closed() {
        let mut a = app();
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/w/api", true)]));
        let mut b = app();
        b.restore(a.saved_state());
        let effects = b.update(Msg::Agents(vec![agent("%2", 2, "web", "/w/web", true)]));
        assert!(!effects.iter().any(|e| matches!(e, Effect::Reopen(_))));
        // Every session closed while aq looks: nothing to reopen next time.
        b.update(Msg::Agents(vec![]));
        assert!(b.saved_state().sessions.is_empty());
    }

    #[test]
    fn n_with_no_session_starts_one_in_aqs_own_folder() {
        let mut a = app();
        a.update(key('N'));
        match &a.overlay {
            Some(Overlay::NewSession(d)) => {
                assert_eq!(d.dir, std::env::current_dir().unwrap());
            }
            other => panic!("no new session box: {other:?}"),
        }
    }

    #[test]
    fn the_message_box_shows_claudes_suggestion_and_tab_or_ctrl_f_fills_it_in() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a.agents[0].suggestion = Some("commit this".into());
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        let tab = || Msg::Key(KeyEvent::from(KeyCode::Tab), Instant::now());
        let text = |a: &App| match &a.overlay {
            Some(Overlay::Prompt(d)) => d.input.text(),
            other => panic!("no message box: {other:?}"),
        };
        a.update(enter());
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(screen.contains("commit this"), "{screen}");
        assert!(screen.contains("Tab suggestion"), "{screen}");
        a.update(tab());
        assert_eq!(text(&a), "commit this");
        // Typed over: the rest of it while it matches, nothing once not.
        a.update(Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now()));
        a.update(enter());
        typed(&mut a, "comm");
        a.update(ctrl('f'));
        assert_eq!(text(&a), "commit this");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now()));
        a.update(enter());
        typed(&mut a, "push");
        a.update(tab());
        assert_eq!(text(&a), "push", "no longer the suggestion");
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(!screen.contains("commit this"), "{screen}");
    }

    #[test]
    fn a_broadcast_over_a_session_has_it_redrawn_once() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let screen = |a: &mut App, text: &str| {
            a.update(Msg::PaneCaptured {
                pane: "%1".into(),
                text: Ok(text.into()),
            })
        };
        let wall = "> hi\nBroadcast message from root@host (Fri 11:00):\nThe system will reboot\n";
        let redraw = vec![Effect::Redraw { pane: "%1".into() }];
        assert_eq!(screen(&mut a, wall), redraw);
        assert!(screen(&mut a, wall).is_empty(), "once, not every capture");
        assert!(screen(&mut a, "> hi").is_empty());
        assert_eq!(screen(&mut a, wall), redraw, "a new broadcast, again");
        // The words in a reply, indented, are not a broadcast.
        a.redrawn = None;
        assert!(screen(&mut a, "  Broadcast message from root shows here").is_empty());
    }

    #[test]
    fn c_opens_the_session_with_mcp_typed_when_its_box_is_empty() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut api = agent("%1", 3, "api", "/w/api", true);
        api.input = InputBox::Empty;
        a.agents = vec![api];
        let popup = |command: &'static str, type_it| Effect::SessionPopup {
            session: "main".into(),
            window: 3,
            pane: "%1".into(),
            title: format!("{command} in api"),
            command,
            type_it,
        };
        assert_eq!(a.update(key('C')), vec![popup("/mcp", true)]);
        // Half a message typed: shown as it is, with nothing added to it.
        a.agents[0].input = InputBox::Holding("half".into());
        assert_eq!(a.update(key('C')), vec![popup("/mcp", false)]);
        assert!(a.status_text().unwrap().contains("not typed"));
    }

    #[test]
    fn c_copies_from_the_picked_sessions_last_reply() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        let said = |a: &mut App, text: &str| {
            let effects = a.update(key('c'));
            assert!(
                matches!(&effects[..], [Effect::ReadConversation { session_id }] if session_id == "s1")
            );
            a.update(Msg::Conversation {
                session_id: "s1".into(),
                said: Ok(vec![
                    Said::Claude("Old: https://old.io/x".into()),
                    Said::User("Next?".into()),
                    Said::Claude(text.into()),
                ]),
            })
        };
        let reply = "The PR is at https://github.com/o/r/pull/7. Run `cargo doc`.";
        assert_eq!(
            said(&mut a, reply),
            [Effect::CopyText(
                "https://github.com/o/r/pull/7\ncargo doc".into()
            )]
        );
        assert!(matches!(&a.overlay, Some(Overlay::Copy(p)) if p.texts.len() == 2));
        a.update(key('q'));
        assert!(said(&mut a, "Nothing here.").is_empty());
        assert_eq!(
            a.status_text(),
            Some("Nothing to copy in its last reply: no link and no code")
        );
    }

    #[test]
    fn r_reads_the_picked_sessions_last_reply_fast() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        let effects = a.update(key('r'));
        assert!(
            matches!(&effects[..], [Effect::ReadConversation { session_id }] if session_id == "s1")
        );
        a.update(Msg::Conversation {
            session_id: "s1".into(),
            said: Ok(vec![
                Said::Claude("Old reply.".into()),
                Said::User("Next?".into()),
                Said::Claude("First part.".into()),
                Said::Tool("Bash ls".into()),
                Said::Claude("Second part.".into()),
            ]),
        });
        let Some(Overlay::Reader(r)) = &a.overlay else {
            panic!("the reader opens");
        };
        assert_eq!(r.words, ["First", "part.", "Second", "part."]);
        // A session that has not replied yet says so.
        a.overlay = None;
        a.update(key('r'));
        a.update(Msg::Conversation {
            session_id: "s1".into(),
            said: Ok(vec![Said::User("Hello".into())]),
        });
        assert!(a.overlay.is_none());
        assert!(a.status_text().unwrap().contains("No reply"));
    }

    #[test]
    fn tab_goes_to_the_last_session_messaged_whatever_was_picked_since() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "docs", "/w/docs", false),
            agent("%3", 3, "web", "/w/web", true),
            agent("%4", 4, "db", "/w/db", true),
        ];
        let tab = || Msg::Key(KeyEvent::from(KeyCode::Tab), Instant::now());
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        let picked = |a: &App| a.picked_agent().unwrap().id.pane.clone();
        let message = |a: &mut App| {
            a.update(enter());
            typed(a, "hi");
            a.update(enter());
        };
        a.update(tab());
        assert_eq!(picked(&a), "%1", "nothing messaged yet");
        assert!(a.status_text().unwrap().contains("h/l"));
        message(&mut a);
        a.update(key('l'));
        a.update(key('l'));
        message(&mut a);
        // Moving past docs and on to db does not count.
        a.update(key('l'));
        assert_eq!(picked(&a), "%4");
        a.update(tab());
        assert_eq!(picked(&a), "%3", "the last messaged");
        a.update(tab());
        assert_eq!(picked(&a), "%1", "and the one before");
        a.update(tab());
        assert_eq!(picked(&a), "%3");
        // With three, Tab goes back and forth between the last two.
        a.update(key('l'));
        message(&mut a);
        a.update(tab());
        assert_eq!(picked(&a), "%3");
        a.update(tab());
        assert_eq!(picked(&a), "%4");
        a.update(tab());
        assert_eq!(picked(&a), "%3");
        // A prompt typed in a session's own window counts too.
        let mut agents = a.agents.clone();
        agents[1].last_prompt = Some("2026-11-12T10:00:00Z".into());
        a.update(Msg::Agents(agents));
        a.update(tab());
        assert_eq!(picked(&a), "%2", "docs, typed in its window");
        a.update(tab());
        assert_eq!(picked(&a), "%4");
        // A session that has gone is not gone back to.
        a.agents.remove(1);
        a.update(tab());
        assert_eq!(picked(&a), "%3");
    }

    #[test]
    fn empty_screen_picks_any_agent_and_goes_to_it() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%3", 3, "web", "/w/web", true),
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "docs", "/w/docs", false),
        ];
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        let picked = |a: &App| a.picked_agent().unwrap().id.pane.clone();
        // The first waiting agent until one is picked; then window order, wrapping.
        assert_eq!(picked(&a), "%1");
        a.update(key('j'));
        assert_eq!(picked(&a), "%2", "a working agent can be picked too");
        a.update(key('j'));
        assert_eq!(picked(&a), "%3");
        a.update(key('j'));
        assert_eq!(picked(&a), "%1");
        a.update(key('k'));
        assert_eq!(picked(&a), "%3");
        assert_eq!(
            a.update(key('g')),
            vec![Effect::GoToWindow { pane: "%3".into() }]
        );
        assert_eq!(
            a.update(key('p')),
            vec![
                Effect::Send {
                    agent: a.agents[0].id.clone(),
                    text: PR_COMMAND.into(),
                    card: None,
                },
                Effect::GoToWindow { pane: "%3".into() },
            ]
        );
        // Not at its prompt: P sends nothing.
        a.update(key('k'));
        assert_eq!(picked(&a), "%2");
        assert!(a.update(key('p')).is_empty());
        assert!(a.status_text().unwrap().contains("busy"));
        // A pick that has gone falls back to the first waiting agent.
        a.agents.remove(2);
        assert_eq!(picked(&a), "%1");
        // With nobody waiting, the first agent; with nobody at all, nothing.
        a.agents.iter_mut().for_each(|x| x.waiting = false);
        assert_eq!(picked(&a), "%1");
        a.agents.clear();
        assert!(a.picked_agent().is_none());
        assert!(a.update(key('g')).is_empty());
        assert_eq!(
            a.overlay, None,
            "Enter opens no message box without an agent"
        );
        a.update(enter());
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn i_messages_the_picked_agent_now_or_once_it_is_idle() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", false),
        ];
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        let send = |pane: &str, n: u32, text: &str| Effect::Send {
            agent: AgentId {
                pane: pane.into(),
                pid: n * 100,
            },
            text: text.into(),
            card: None,
        };
        a.update(enter());
        typed(&mut a, "hello");
        assert_eq!(a.update(enter()), [send("%1", 1, "hello")]);
        assert_eq!(a.overlay, None);
        // Esc drops the message.
        a.update(key('i'));
        typed(&mut a, "never");
        assert!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now()))
                .is_empty()
        );
        assert_eq!(a.overlay, None);
        // A working agent gets it when it is next at its prompt, both messages as one.
        a.update(key('j'));
        a.update(key('i'));
        typed(&mut a, "next");
        assert!(a.update(enter()).is_empty());
        a.update(key('i'));
        typed(&mut a, "more");
        assert!(a.update(enter()).is_empty());
        assert!(a.prompt_waiting(&a.agents[1].id));
        let effects = a.update(Msg::Agents(vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
        ]));
        assert!(
            effects.contains(&send("%2", 2, "next\n\nmore")),
            "{effects:?}"
        );
        assert!(!a.prompt_waiting(&a.agents[1].id));
    }

    #[test]
    fn ctrl_p_brings_back_text_from_a_box_that_closed() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", false)];
        let esc = || Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now());
        let text = |a: &App| a.message_box().map(TextInput::text);
        a.update(key('i'));
        a.update(ctrl('p'));
        assert_eq!(text(&a).as_deref(), Some(""), "nothing typed yet");
        typed(&mut a, "a long message");
        a.update(esc());
        a.update(key('i'));
        typed(&mut a, "second");
        a.update(esc());
        assert_eq!(a.typed, ["a long message", "second"]);
        a.update(key('i'));
        let screen = crate::ui::tests::render(&a, 100, 30);
        assert!(screen.contains("Ctrl-P typed before"), "{screen}");
        typed(&mut a, "now");
        a.update(ctrl('p'));
        assert_eq!(text(&a).as_deref(), Some("second"));
        a.update(ctrl('p'));
        assert_eq!(text(&a).as_deref(), Some("a long message"));
        a.update(ctrl('p'));
        assert_eq!(text(&a).as_deref(), Some("a long message"), "the oldest");
        a.update(ctrl('n'));
        assert_eq!(text(&a).as_deref(), Some("second"));
        a.update(ctrl('n'));
        assert_eq!(text(&a).as_deref(), Some("now"), "back to the draft");
        // Kept once, as the newest.
        a.update(ctrl('p'));
        a.update(ctrl('p'));
        a.update(esc());
        assert_eq!(a.typed, ["second", "a long message"]);
        assert_eq!(a.saved_state().typed, a.typed);
    }

    #[test]
    fn colon_runs_a_command_by_its_name_or_the_start_of_it() {
        let mut a = app();
        let type_in = |a: &mut App, text: &str| {
            a.update(key(':'));
            text.chars().for_each(|c| {
                a.update(key(c));
            });
        };
        type_in(&mut a, "se");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Tab), Instant::now()));
        assert_eq!(
            a.typing_in().map(TextInput::text).as_deref(),
            Some("settings")
        );
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert!(matches!(a.overlay, Some(Overlay::Settings(_))));
        a.overlay = None;
        type_in(&mut a, "h");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert!(matches!(a.overlay, Some(Overlay::Help { .. })));
        a.overlay = None;
        // A name it does not know is said, and nothing happens.
        type_in(&mut a, "zz");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert_eq!(a.overlay, None);
        assert!(
            a.status_text()
                .is_some_and(|s| s.contains("No command :zz"))
        );
        // Esc closes the box without running anything.
        type_in(&mut a, "q");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now()));
        assert!(!a.quit && a.overlay.is_none());
        type_in(&mut a, "q");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert!(a.quit);
    }

    #[test]
    fn f1_opens_help_that_pages_like_vim_but_never_over_typing() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let press =
            |code: KeyCode, mods: KeyModifiers| Msg::Key(KeyEvent::new(code, mods), Instant::now());
        let help = |a: &App| match a.overlay {
            Some(Overlay::Help { scroll }) => scroll,
            _ => panic!("help is not open: {:?}", a.overlay),
        };
        a.screen = Some((80, 30));
        let half = (crate::permission::body_size((80, 30), false, crate::permission::GIST_ROWS).1
            / 2) as u16;
        a.update(press(KeyCode::F(1), KeyModifiers::NONE));
        assert_eq!(help(&a), 0);
        a.update(press(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(help(&a), half, "Ctrl-d is half a page");
        a.update(key('k'));
        a.update(press(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(help(&a), 0);
        a.update(key('G'));
        assert!(help(&a) > half);
        a.update(key('g'));
        assert_eq!(help(&a), 0);
        a.update(key('q'));
        assert_eq!(a.overlay, None);
        // Over a reason being typed, F1 does nothing.
        a.overlay = Some(Overlay::Deny(DenyDraft {
            card: 1,
            input: TextInput::single_line(),
        }));
        a.update(press(KeyCode::F(1), KeyModifiers::NONE));
        assert!(matches!(a.overlay, Some(Overlay::Deny(_))));
    }

    #[test]
    fn ctrl_d_on_the_empty_screen_does_not_cycle_the_pick() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
        ];
        a.update(Msg::Key(
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL),
            Instant::now(),
        ));
        assert_eq!(a.picked_agent().unwrap().id.pane, "%1");
    }

    #[test]
    fn a_on_the_empty_screen_approves_the_picked_session() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let idle = agent("%1", 1, "api", "/w/api", true);
        a.agents = vec![idle.clone()];
        assert_eq!(
            a.update(key('a')),
            [Effect::Send {
                agent: idle.id,
                text: APPROVE_MESSAGE.into(),
                card: None,
            }]
        );
    }

    #[test]
    fn a_paste_goes_into_the_open_box_and_never_acts_as_keys() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        let paste = |a: &mut App, text: &str| a.update(Msg::Paste(text.into(), Instant::now()));
        // No box: ignored, though it holds keys that would act.
        assert!(paste(&mut a, "x\nQ").is_empty());
        assert_eq!(a.overlay, None);
        assert!(!a.quit);
        // A one-line box: line breaks become spaces, so nothing is sent.
        a.update(key('i'));
        assert!(paste(&mut a, "first line\r\nsecond\tline\n").is_empty());
        let Some(Overlay::Prompt(d)) = &a.overlay else {
            panic!("{:?}", a.overlay)
        };
        assert_eq!(d.input.text(), "first line second line");
        // A multi-line box keeps them.
        a.overlay = Some(Overlay::Comment(CommentDraft {
            card: 1,
            target: crate::review::Target {
                path: "a.rs".into(),
                line: 1,
                end_line: 1,
                side: crate::review::Side::New,
            },
            input: TextInput::multi_line(),
        }));
        paste(&mut a, "one\ntwo");
        let Some(Overlay::Comment(d)) = &a.overlay else {
            panic!()
        };
        assert_eq!(d.input.text(), "one\ntwo");
    }

    #[test]
    fn a_message_goes_to_an_empty_box_even_when_busy_but_never_onto_typed_text() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut busy = agent("%1", 1, "api", "/w/api", true);
        // Turn over, a background job still running: Claude says busy.
        busy.status = AgentStatus::Busy;
        busy.input = InputBox::Holding("half typed".into());
        a.agents = vec![busy.clone()];
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        typed(&mut a, "next");
        let enter = Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        assert!(a.update(enter).is_empty(), "never pasted onto typed text");
        assert!(
            a.status_text()
                .unwrap()
                .contains("has text typed in its box")
        );
        assert!(a.prompt_waiting(&busy.id) && a.prompt_has_text(&busy.id));
        // Unread screen and busy: still waits.
        busy.input = InputBox::Unseen;
        assert!(a.update(Msg::Agents(vec![busy.clone()])).is_empty());
        // The box is cleared: sent, though Claude still says busy.
        busy.input = InputBox::Empty;
        assert_eq!(
            a.update(Msg::Agents(vec![busy.clone()])),
            [Effect::Send {
                agent: busy.id.clone(),
                text: "next".into(),
                card: None,
            }]
        );
    }

    #[test]
    fn a_session_that_has_not_had_a_turn_yet_takes_a_message() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        // Just started: no turn has ended, so nothing marked it waiting.
        let mut fresh = agent("%1", 1, "new", "/w/new", false);
        fresh.status = AgentStatus::Idle;
        fresh.input = InputBox::Empty;
        a.agents = vec![fresh.clone()];
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        typed(&mut a, "hello");
        let enter = Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        assert_eq!(
            a.update(enter),
            [Effect::Send {
                agent: fresh.id.clone(),
                text: "hello".into(),
                card: None,
            }]
        );
        // Working, or with its screen unread: the message waits.
        fresh.status = AgentStatus::Busy;
        a.agents = vec![fresh.clone()];
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        typed(&mut a, "more");
        let enter = Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        assert!(a.update(enter).is_empty());
        assert!(a.prompt_waiting(&fresh.id));
    }

    #[test]
    fn double_esc_stops_the_picked_agent() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut busy = agent("%1", 1, "api", "/w/api", false);
        busy.waiting = false;
        a.agents = vec![busy];
        let t0 = Instant::now();
        let esc = |t| Msg::Key(KeyEvent::from(KeyCode::Esc), t);
        // One Esc only hints; a second too late hints again.
        assert!(a.update(esc(t0)).is_empty());
        assert_eq!(a.status_text(), Some("Esc again to stop api"));
        assert!(a.update(esc(t0 + Duration::from_secs(2))).is_empty());
        // Two close together interrupt it and drop a queued message.
        a.prompts.insert(a.agents[0].id.clone(), "later".into());
        let t1 = t0 + Duration::from_secs(5);
        a.update(esc(t1));
        assert_eq!(
            a.update(esc(t1 + Duration::from_millis(300))),
            [Effect::Interrupt { pane: "%1".into() }]
        );
        assert!(a.prompts.is_empty());
        assert_eq!(
            a.status_text(),
            Some("Stopped api and dropped its queued message")
        );
        // An idle agent gets no Escape: Claude Code would open its rewind menu.
        a.agents[0].waiting = true;
        let t2 = t1 + Duration::from_secs(5);
        a.update(esc(t2));
        assert!(a.update(esc(t2)).is_empty());
        assert_eq!(a.status_text(), Some("api is not working on anything"));
        // The Esc that closes the message box is the first of the two.
        a.agents[0].waiting = false;
        let t3 = t2 + Duration::from_secs(5);
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), t3));
        assert!(matches!(a.overlay, Some(Overlay::Prompt(_))));
        assert!(a.update(esc(t3)).is_empty());
        assert!(a.overlay.is_none());
        assert_eq!(a.status_text(), Some("Esc again to stop api"));
        assert_eq!(
            a.update(esc(t3 + Duration::from_millis(300))),
            [Effect::Interrupt { pane: "%1".into() }]
        );
    }

    #[test]
    fn s_pushes_and_capital_i_stops_for_the_queued_message() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut busy = agent("%1", 1, "api", "/w/api", false);
        busy.input = InputBox::Empty;
        let id = busy.id.clone();
        a.agents = vec![busy];
        let key = |c| Msg::Key(KeyEvent::from(KeyCode::Char(c)), Instant::now());
        // Nothing queued: both only say so.
        assert!(a.update(key('s')).is_empty());
        assert_eq!(a.status_text(), Some("No message queued for api"));
        assert!(a.update(key('I')).is_empty());
        // Typed text in its box, or a question open: s waits.
        a.prompts.insert(id.clone(), "later".into());
        a.agents[0].input = InputBox::Holding("half".into());
        assert!(a.update(key('s')).is_empty());
        assert_eq!(
            a.status_text(),
            Some("api has text typed in its box: clear it there first")
        );
        a.agents[0].input = InputBox::Unseen;
        assert!(a.update(key('s')).is_empty());
        assert!(a.prompt_waiting(&id));
        // I stops the turn and keeps the message for when it is idle.
        assert_eq!(
            a.update(key('I')),
            [Effect::Interrupt { pane: "%1".into() }]
        );
        assert!(a.prompt_waiting(&id));
        // An empty box while it works: s pastes it in now.
        a.agents[0].input = InputBox::Empty;
        assert_eq!(
            a.update(key('s')),
            [Effect::Send {
                agent: id.clone(),
                text: "later".into(),
                card: None,
            }]
        );
        assert!(!a.prompt_waiting(&id));
        assert_eq!(a.status_text(), Some("Pushed the queued message to api"));
    }

    #[test]
    fn bang_opens_a_shell_where_the_card_or_session_is() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        let e = a.update(key('!'));
        assert!(
            matches!(&e[..], [Effect::Shell { dir, title, session_id: Some(s), command: None }]
                if dir == std::path::Path::new("/w/api") && title.contains("api") && s == "s1"),
            "{e:?}"
        );
        a.queue.push(crate::queue::tests::card(
            1,
            "/w/web",
            CardKind::Review(crate::model::ReviewCard::new(
                1,
                "a".into(),
                "b".into(),
                Vec::new(),
                Vec::new(),
                false,
            )),
            0,
        ));
        let e = a.update(key('!'));
        assert!(
            matches!(&e[..], [Effect::Shell { dir, .. }] if dir == std::path::Path::new("/w/web")),
            "{e:?}"
        );
    }

    #[test]
    fn e_opens_a_quick_session() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        assert_eq!(a.update(key('E')), vec![Effect::QuickSession]);
    }

    #[test]
    fn a_selection_is_looked_up_in_the_card_or_else_the_picked_session() {
        let mut a = App::new(Config::default(), builtin_themes());
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        assert_eq!(a.selected_from(), (vec![], Some("s1".into())));
        let question = CardKind::Question(crate::question::QuestionCard {
            text: "Ship it?".into(),
            scroll: 0,
            flag: Default::default(),
            items: Default::default(),
        });
        a.queue
            .push(crate::queue::tests::card(1, "/w/api", question, 0));
        assert_eq!(
            a.selected_from(),
            (vec![Said::Claude("Ship it?".into())], None)
        );
        // A window over the card shows its own text.
        a.overlay = Some(Overlay::Help { scroll: 0 });
        assert_eq!(a.selected_from(), (vec![], None));
    }

    #[test]
    fn dragging_selects_and_letting_go_copies() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let t = Instant::now();
        let mouse = |kind, col, row| Msg::Mouse {
            kind,
            col,
            row,
            at: t,
        };
        assert!(a.update(mouse(MouseKind::Down, 2, 3)).is_empty());
        a.update(mouse(MouseKind::Drag, 9, 4));
        assert_eq!(
            a.selection,
            Some(Selection {
                from: (2, 3),
                to: (9, 4),
                unit: Unit::Cell
            })
        );
        assert_eq!(
            a.update(mouse(MouseKind::Up, 10, 4)),
            [Effect::Copy(Selection {
                from: (2, 3),
                to: (10, 4),
                unit: Unit::Cell
            })]
        );
        // It stays shown until a key; a click alone copies nothing.
        assert!(a.selection.is_some());
        a.update(key('j'));
        assert_eq!(a.selection, None);
        a.update(mouse(MouseKind::Down, 5, 5));
        assert!(a.update(mouse(MouseKind::Up, 5, 5)).is_empty());
        assert_eq!(a.selection, None);
        // A resize drops it: it may lie off the new screen.
        a.update(mouse(MouseKind::Down, 2, 3));
        a.update(mouse(MouseKind::Drag, 9, 4));
        a.update(Msg::Resize {
            width: 5,
            height: 2,
        });
        assert_eq!(a.selection, None);
    }

    #[test]
    fn clicks_in_a_row_select_a_word_then_the_line_and_copy_it() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let t = Instant::now();
        let click = |a: &mut App, col, ms| {
            let at = t + Duration::from_millis(ms);
            a.update(Msg::Mouse {
                kind: MouseKind::Down,
                col,
                row: 2,
                at,
            });
            a.update(Msg::Mouse {
                kind: MouseKind::Up,
                col,
                row: 2,
                at,
            })
        };
        let copied = |unit| {
            vec![Effect::Copy(Selection {
                from: (4, 2),
                to: (4, 2),
                unit,
            })]
        };
        assert!(click(&mut a, 4, 0).is_empty());
        assert_eq!(click(&mut a, 4, 200), copied(Unit::Word));
        assert_eq!(click(&mut a, 4, 400), copied(Unit::Line));
        // A fourth starts over as a plain click.
        assert!(click(&mut a, 4, 600).is_empty());
        assert_eq!(click(&mut a, 4, 800), copied(Unit::Word));
        // Too slow, or on another cell: a plain click again.
        assert!(click(&mut a, 4, 1400).is_empty());
        assert!(click(&mut a, 5, 1500).is_empty());
    }

    #[test]
    fn n_starts_a_session_where_you_are_with_or_without_a_prompt() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a.update(key('N'));
        assert!(matches!(&a.overlay, Some(Overlay::NewSession(d)) if d.name == "api"));
        for c in "fix the flaky test".chars() {
            a.update(key(c));
        }
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        assert_eq!(
            a.update(enter()),
            [Effect::NewSession {
                agent: AgentKind::Claude,
                dir: "/w/api".into(),
                prompt: Some("fix the flaky test".into()),
                worktree: false,
            }]
        );
        assert_eq!(a.overlay, None);
        // Empty: claude with no prompt. Tab: in a worktree of its own.
        a.update(key('N'));
        a.update(Msg::Key(KeyEvent::from(KeyCode::Tab), Instant::now()));
        assert_eq!(
            a.update(enter()),
            [Effect::NewSession {
                agent: AgentKind::Claude,
                dir: "/w/api".into(),
                prompt: None,
                worktree: true,
            }]
        );
        assert!(a.status_text().unwrap().contains("a new worktree of api"));
        // Esc: nothing.
        a.update(key('N'));
        let esc = Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now());
        assert!(a.update(esc).is_empty());
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn shift_p_switches_the_picked_sessions_permission_mode() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", false)];
        a.update(key('P'));
        assert_eq!(
            a.overlay,
            Some(Overlay::PermissionMode(a.agents[0].id.clone()))
        );
        let screen = crate::ui::tests::render(&a, 90, 12);
        assert!(screen.contains("Permission mode for api"), "{screen}");
        assert!(screen.contains("e accept edits"), "{screen}");
        assert!(a.update(key('j')).is_empty(), "other keys do nothing");
        // Even mid-turn: Shift+Tab needs no prompt to type at.
        assert_eq!(
            a.update(key('p')),
            [Effect::SetPermissionMode {
                agent: a.agents[0].id.clone(),
                mode: "plan",
            }]
        );
        assert_eq!(a.overlay, None);
        assert_eq!(a.status_text(), Some("Switching api to plan mode"));
    }

    #[test]
    fn each_tab_shows_its_sessions_permission_mode_and_keeps_it_while_hidden() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let with = |mode| {
            let mut x = agent("%1", 1, "api", "/w/api", true);
            x.permission_mode = mode;
            let mut y = agent("%2", 2, "web", "/w/web", false);
            y.permission_mode = Some("auto");
            vec![x, y]
        };
        a.update(Msg::Agents(with(Some("plan"))));
        let screen = crate::ui::tests::render(&a, 100, 12);
        assert!(screen.contains("1 api ⏸ plan"), "{screen}");
        // Auto, the usual mode, is left off.
        assert!(
            screen.contains("2 web") && !screen.contains("auto"),
            "{screen}"
        );
        // A menu hides the footer: the mode last seen stays.
        a.update(Msg::Agents(with(None)));
        assert_eq!(a.agents[0].permission_mode, Some("plan"));
    }

    #[test]
    fn every_permission_key_names_a_mode_aq_can_read() {
        for (_, mode) in PERMISSION_KEYS {
            assert!(
                crate::agents::tmux::PERMISSION_MODES
                    .iter()
                    .any(|(m, _)| *m == mode)
            );
        }
    }

    #[test]
    fn f_hands_the_picked_session_to_the_chosen_agent() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut codex = agent("%2", 2, "web", "/w/web", true);
        codex.kind = AgentKind::Codex;
        codex.group = "shop".into();
        a.agents = vec![agent("%1", 1, "api", "/w/api", true), codex];
        a.picked = Some(a.agents[1].id.clone());
        assert!(a.update(key('F')).is_empty());
        assert_eq!(a.overlay, Some(Overlay::Handoff(a.agents[1].id.clone())));
        let screen = crate::ui::tests::render(&a, 90, 12);
        assert!(screen.contains("Hand web over to"), "{screen}");
        assert!(screen.contains("x Codex"), "{screen}");
        assert!(a.update(key('j')).is_empty(), "other keys do nothing");
        assert!(a.overlay.is_some());
        assert_eq!(
            a.update(key('c')),
            [Effect::Handoff {
                from: crate::persist::OpenSession {
                    tmux_session: "main".into(),
                    group: "shop".into(),
                    window: "web".into(),
                    dir: PathBuf::from("/w/web"),
                    session_id: "s2".into(),
                    agent: AgentKind::Codex,
                },
                to: AgentKind::Claude,
            }]
        );
        assert_eq!(a.overlay, None);
        a.update(key('F'));
        assert!(a.update(key('q')).is_empty());
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn f_on_a_card_hands_over_the_cards_session() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
        ];
        a.picked = Some(a.agents[0].id.clone());
        let mut c = crate::queue::tests::card(
            1,
            "/w/web",
            CardKind::Review(crate::model::ReviewCard::new(
                1,
                "a".into(),
                "b".into(),
                Vec::new(),
                Vec::new(),
                false,
            )),
            0,
        );
        c.agent = a.agents[1].id.clone();
        a.queue.push(c);
        a.update(key('F'));
        assert_eq!(a.overlay, Some(Overlay::Handoff(a.agents[1].id.clone())));
    }

    #[test]
    fn x_restarts_a_session_at_its_prompt_and_a_busy_one_after_its_turn() {
        let mut a = app();
        let api = agent("%1", 1, "api", "/w/api", true);
        let web = agent("%2", 2, "web", "/w/web", false);
        a.update(Msg::Agents(vec![api.clone(), web.clone()]));
        // At its prompt: now, in its own pane.
        a.picked = Some(api.id.clone());
        let effects = a.update(key('X'));
        assert!(
            matches!(&effects[..], [Effect::Restart { agent, session }]
                if *agent == api.id && session.session_id == "s1"),
            "{effects:?}"
        );
        assert_eq!(a.status_text(), Some("Restarting api"));
        // Its cards go to the agent that resumes in the pane.
        let mut c = crate::queue::tests::card(
            2,
            "/w/api",
            CardKind::Review(crate::model::ReviewCard::new(
                1,
                "a".into(),
                "b".into(),
                Vec::new(),
                Vec::new(),
                false,
            )),
            0,
        );
        c.agent = api.id.clone();
        a.queue.push(c);
        let mut resumed = api.clone();
        resumed.id.pid = 999;
        a.update(Msg::Agents(vec![resumed.clone(), web.clone()]));
        assert_eq!(a.queue.iter().next().unwrap().agent, resumed.id);
        assert_eq!(a.picked, Some(resumed.id.clone()));
        a.queue = Default::default();
        // Busy: once its turn ends.
        a.picked = Some(web.id.clone());
        for c in [':', 'r', 'e'] {
            a.update(key(c));
        }
        assert!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()))
                .is_empty()
        );
        assert_eq!(a.status_text(), Some("web restarts once its turn ends"));
        let mut done = web.clone();
        done.waiting = true;
        done.status = AgentStatus::Idle;
        let effects = a.update(Msg::Agents(vec![resumed, done]));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::Restart { agent, .. } if *agent == web.id)),
            "{effects:?}"
        );
    }

    #[test]
    fn the_bar_tells_of_a_new_release_and_update_restarts_old_sessions() {
        use crate::update::KindVersion;
        let mut a = app();
        let api = agent("%1", 1, "api", "/w/api", true);
        a.update(Msg::Agents(vec![api.clone()]));
        assert_eq!(a.update_notice(), None);
        // Nothing found to update yet.
        for c in [':', 'u'] {
            a.update(key(c));
        }
        assert!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()))
                .is_empty()
        );
        let version = |installed: &str, latest: Option<&str>| KindVersion {
            kind: AgentKind::Claude,
            installed: Some(installed.into()),
            latest: latest.map(Into::into),
            changed_at: None,
        };
        a.update(Msg::Versions {
            versions: vec![version("2.0.0", Some("2.0.1"))],
            stale: vec![],
            online: true,
        });
        assert_eq!(
            a.update_notice().as_deref(),
            Some("Claude Code 2.0.1 is out")
        );
        let screen = crate::ui::tests::render(&a, 120, 10);
        assert!(screen.contains("2.0.1 is out: :update"), "{screen}");
        for c in [':', 'u'] {
            a.update(key(c));
        }
        assert_eq!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now())),
            [Effect::UpdateAgents(vec![AgentKind::Claude])]
        );
        // Done: versions are read again, without npm, and the sessions on
        // the old program restart.
        let effects = a.update(Msg::Updated(vec![(AgentKind::Claude, Ok(()))]));
        assert!(matches!(
            &effects[..],
            [Effect::CheckVersions { online: false, .. }]
        ));
        let effects = a.update(Msg::Versions {
            versions: vec![version("2.0.1", None)],
            stale: vec![api.id.clone()],
            online: false,
        });
        assert!(matches!(&effects[..], [Effect::Restart { agent, .. }] if *agent == api.id));
        // The newest release heard of stays without asking npm again.
        assert_eq!(a.versions[0].latest.as_deref(), Some("2.0.1"));
        assert_eq!(a.update_notice(), None);
        // A session started before its program changed is told of.
        a.update(Msg::Versions {
            versions: vec![version("2.0.1", None)],
            stale: vec![api.id.clone()],
            online: false,
        });
        assert_eq!(
            a.update_notice().as_deref(),
            Some("1 session on an old version")
        );
    }

    #[test]
    fn m_switches_the_picked_agents_model() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", false),
        ];
        let esc = || Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now());
        a.update(key('m'));
        assert_eq!(a.overlay, Some(Overlay::Model(a.agents[0].id.clone())));
        let screen = crate::ui::tests::render(&a, 90, 12);
        assert!(screen.contains("Model for api"), "{screen}");
        assert!(screen.contains("o opus"), "{screen}");
        assert!(a.update(key('j')).is_empty(), "other keys do nothing");
        assert!(a.overlay.is_some());
        assert!(a.update(esc()).is_empty());
        assert_eq!(a.overlay, None);
        a.update(key('m'));
        assert_eq!(
            a.update(key('o')),
            [Effect::SwitchModel {
                agent: a.agents[0].id.clone(),
                model: "opus",
            }]
        );
        assert_eq!(a.overlay, None);
        assert_eq!(a.status_text(), Some("Switched api to opus"));
        // Not at its prompt: there is nowhere to type the command.
        a.update(key('j'));
        a.update(key('m'));
        assert_eq!(a.overlay, None);
        assert!(a.status_text().unwrap().contains("busy"));
        // :model opens the same menu.
        a.update(key('k'));
        for c in [':', 'm', 'o'] {
            a.update(key(c));
        }
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert_eq!(a.overlay, Some(Overlay::Model(a.agents[0].id.clone())));
    }

    fn two_groups() -> App {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut db = agent("%3", 1, "db", "/w/db", true);
        db.session = "work".into();
        a.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
            db,
        ];
        a
    }

    #[test]
    fn tabs_are_grouped_by_tmux_session_one_row_each() {
        let a = two_groups();
        let screen = crate::ui::tests::render(&a, 120, 30);
        let row = |name: &str| {
            screen
                .lines()
                .find(|l| l.trim_start_matches(['"', ' ']).starts_with(name))
                .unwrap_or_else(|| panic!("no {name} row: {screen}"))
                .to_string()
        };
        assert!(row("main").contains("1 api") && row("main").contains("2 web"));
        assert!(row("work").contains("1 db") && !row("work").contains("api"));
        assert!(!screen.contains("main:1"), "{screen}");
    }

    #[test]
    fn the_tabs_of_every_row_start_in_one_column() {
        let mut a = two_groups();
        a.agents[2].group = "infra-tools".into();
        let screen = crate::ui::tests::render(&a, 120, 30);
        let first_tab = |name: &str| {
            let line = screen
                .lines()
                .find(|l| l.trim_start_matches(['"', ' ']).starts_with(name))
                .unwrap_or_else(|| panic!("no {name} row: {screen}"));
            line.chars().position(|c| c == '●')
        };
        assert!(first_tab("main").is_some(), "{screen}");
        assert_eq!(first_tab("main"), first_tab("infra-tools"), "{screen}");
    }

    #[test]
    fn a_workspaces_windows_get_a_row_of_their_own_in_the_same_tmux_session() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let mut ui = agent("%3", 3, "ui", "/w/billing/ui", true);
        ui.group = "billing".into();
        let mut svc = agent("%4", 4, "svc", "/w/billing/svc", true);
        svc.group = "billing".into();
        a.agents = vec![agent("%1", 1, "api", "/w/api", true), ui, svc];
        let screen = crate::ui::tests::render(&a, 120, 30);
        let row = |name: &str| {
            screen
                .lines()
                .find(|l| l.trim_start_matches(['"', ' ']).starts_with(name))
                .unwrap_or_else(|| panic!("no {name} row: {screen}"))
                .to_string()
        };
        assert!(row("main").contains("1 api") && !row("main").contains("ui"));
        assert!(row("billing").contains("3 ui") && row("billing").contains("4 svc"));
    }

    #[test]
    fn a_messages_every_session_in_the_picked_ones_group() {
        let mut a = two_groups();
        a.update(key('A'));
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(screen.contains("Message every session in main"), "{screen}");
        typed(&mut a, "rebase on main");
        let effects = a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        let mut reached: Vec<String> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send { agent, .. } => Some(agent.pane.clone()),
                _ => None,
            })
            .chain(a.prompts.keys().map(|id| id.pane.clone()))
            .collect();
        reached.sort();
        assert_eq!(reached, ["%1", "%2"]);
        assert!(a.status_text().unwrap().contains("2 sessions in main"));
    }

    #[test]
    fn x_closes_the_picked_agent_only_after_yes() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        let esc = || Msg::Key(KeyEvent::from(KeyCode::Esc), Instant::now());
        a.update(key('x'));
        assert_eq!(a.overlay, Some(Overlay::CloseAgent(a.agents[0].id.clone())));
        assert!(
            a.update(key('j')).is_empty(),
            "other keys do nothing while asking"
        );
        assert!(a.update(esc()).is_empty());
        assert_eq!(a.overlay, None);
        a.update(key('x'));
        assert!(a.update(key('n')).is_empty());
        a.update(key('x'));
        assert_eq!(
            a.update(key('y')),
            [Effect::ClosePane { pane: "%1".into() }]
        );
        assert_eq!(a.overlay, None);
        assert_eq!(a.status_text(), Some("Closed api"));
    }

    #[test]
    fn empty_screen_reads_the_picked_agents_screen() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.update(Msg::Agents(vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
        ]));
        let tick = || Msg::Tick(Instant::now());
        let capture = |pane: &str| vec![Effect::CapturePane { pane: pane.into() }];
        let first = a.update(tick());
        assert!(matches!(
            first.last(),
            Some(Effect::CheckVersions { online: true, .. })
        ));
        assert_eq!(first[..first.len() - 1], capture("%1"));
        // One capture at a time: the next tick and a new pick ask for none.
        assert!(a.update(tick()).is_empty());
        assert!(a.update(key('j')).is_empty());
        // A screen for the old pick is kept but not shown for the new one.
        a.update(Msg::PaneCaptured {
            pane: "%1".into(),
            text: Ok("> ".into()),
        });
        assert_eq!(a.picked_preview(), None);
        assert_eq!(a.update(tick()), capture("%2"));
        a.update(Msg::PaneCaptured {
            pane: "%2".into(),
            text: Ok("done\n> ".into()),
        });
        assert_eq!(a.picked_preview(), Some(&Ok("done\n> ".to_string())));
        // Closed since the last list of sessions: no error in its place.
        assert_eq!(a.update(tick()), capture("%2"));
        let mut failed = |e: &str| {
            a.update(Msg::PaneCaptured {
                pane: "%2".into(),
                text: Err(e.into()),
            });
            a.picked_preview().cloned()
        };
        assert_eq!(
            failed("Could not read %2: can't find pane: %2"),
            Some(Ok("done\n> ".to_string()))
        );
        let other = "Could not read %2: timed out";
        assert_eq!(failed(other), Some(Err(other.into())));
        assert!(!a.capturing);
    }

    #[test]
    fn a_held_send_is_taken_back_by_the_same_key() {
        let mut a = app();
        let id = commented(&mut a);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(a.update(key('s')).is_empty(), "held");
        assert!(a.held.contains_key(&id));
        assert!(a.update(key('s')).is_empty());
        assert_eq!(a.status_text(), Some("Taken back: nothing was sent"));
        assert!(a.held.is_empty() && a.sending.is_empty());
        // Nothing goes out when the agent is at its prompt again.
        assert!(
            !a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]))
                .iter()
                .any(|e| matches!(e, Effect::Send { .. }))
        );
        assert_eq!(a.queue.len(), 1);
        // And the card sends as before.
        assert!(matches!(
            a.update(key('s')).as_slice(),
            [Effect::Send { card: Some(c), .. }] if *c == id
        ));
    }

    #[test]
    fn a_held_send_says_when_the_agent_waits_on_another_card() {
        let mut a = app();
        commented(&mut a);
        let agent_id = a.queue.current().unwrap().agent.clone();
        assert_eq!(a.queued_status(&agent_id), QUEUED_STATUS);
        let mut asked =
            crate::queue::tests::card(77, "/a", CardKind::Permission(Default::default()), 0);
        asked.agent = agent_id.clone();
        a.queue.push(asked);
        assert_eq!(a.queued_status(&agent_id), QUEUED_ASKED);
    }

    #[test]
    fn a_held_send_says_when_the_agents_box_is_in_the_way() {
        let mut a = app();
        commented(&mut a);
        let mut busy = agent("%1", 1, "api", "/a", true);
        busy.status = crate::agents::AgentStatus::Busy;
        busy.input = InputBox::Unseen;
        a.update(Msg::Agents(vec![busy.clone()]));
        let id = busy.id.clone();
        assert_eq!(
            a.queued_status(&id),
            QUEUED_HIDDEN,
            "turn over, no box seen"
        );
        busy.input = InputBox::Holding("/btw why".into());
        a.update(Msg::Agents(vec![busy.clone()]));
        assert_eq!(a.queued_status(&id), QUEUED_TYPED);
        busy.waiting = false;
        busy.input = InputBox::Unseen;
        a.update(Msg::Agents(vec![busy]));
        assert_eq!(a.queued_status(&id), QUEUED_STATUS, "still working");
    }

    #[test]
    fn send_to_a_working_agent_waits_until_it_is_idle() {
        let mut a = app();
        let id = commented(&mut a);
        // The user typed into the window: working again.
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(a.update(key('s')).is_empty(), "held, not sent");
        assert_eq!(a.status_text(), Some(QUEUED_STATUS));
        assert_eq!(a.queue.len(), 1);
        let screen = crate::ui::tests::render(&a, 100, 20);
        assert!(screen.contains(QUEUED_STATUS), "{screen}");
        // Waiting, but `claude agents` still says busy: not yet.
        let mut busy = agent("%1", 1, "api", "/a", true);
        busy.status = crate::agents::AgentStatus::Busy;
        let effects = a.update(Msg::Agents(vec![busy]));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Send { .. })),
            "{effects:?}"
        );
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        let sends: Vec<&Effect> = effects
            .iter()
            .filter(|e| matches!(e, Effect::Send { card: Some(c), .. } if *c == id))
            .collect();
        assert_eq!(sends.len(), 1, "{effects:?}");
        a.update(Msg::SendDone { card: id });
        assert!(a.queue.is_empty());
        assert_eq!(a.status_text(), Some("Sent 1 comment to api"));
    }

    #[test]
    fn changes_made_while_a_send_is_held_stay_unreviewed() {
        let mut a = app();
        let id = commented(&mut a);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(a.update(key('s')).is_empty(), "held, not sent");
        // The agent finishes again: the held message goes, and a fresh
        // diff of the newer tree is asked for.
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        let req = effects
            .iter()
            .find_map(|e| match e {
                Effect::ComputeReview(r) => Some(r.clone()),
                _ => None,
            })
            .expect("a recompute");
        a.update(computed(req, "base", "t2", fixture_files()));
        assert_eq!(
            review(&a).to_tree,
            "t1",
            "the card being sent keeps its diff"
        );
        a.update(Msg::SendDone { card: id });
        assert_eq!(
            a.rounds[std::path::Path::new("/a")].tree,
            "t1",
            "t2 was never shown"
        );
    }

    #[test]
    fn a_card_being_sent_takes_no_more_edits() {
        let mut a = app();
        let id = commented(&mut a);
        assert!(matches!(
            a.update(key('s')).as_slice(),
            [Effect::Send { .. }]
        ));
        for k in ['c', 'x', 'r'] {
            a.status_msg = None;
            assert!(a.update(key(k)).is_empty(), "{k}");
            assert_eq!(a.overlay, None, "{k}");
            assert_eq!(a.status_text(), Some("Sending…"), "{k}");
        }
        assert_eq!(review(&a).current_comments().count(), 1);
        // Held for a busy agent: the same, saying why.
        let mut b = app();
        commented(&mut b);
        b.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        b.update(key('s'));
        b.update(key('c'));
        assert_eq!(b.overlay, None);
        assert_eq!(b.status_text(), Some(QUEUED_STATUS));
        a.update(Msg::SendDone { card: id });
        assert!(a.queue.is_empty());
    }

    #[test]
    fn an_open_permission_prompt_holds_the_send() {
        let mut a = app();
        let id = commented(&mut a);
        a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", false)]));
        assert!(a.update(key('s')).is_empty());
        let ask = HookRequest::Permission {
            session_id: "s1".into(),
            cwd: "/a".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            pane: Some("%1".into()),
        };
        a.update(Msg::Ipc {
            checkout: None,
            req_id: 9,
            req: ask,
            at: SystemTime::UNIX_EPOCH,
            now: Instant::now(),
        });
        // The agent shows as waiting, but on the permission menu.
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/a", true)]));
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::Send { .. })),
            "{effects:?}"
        );
        let effects = a.update(Msg::HookGone { req_id: 9 });
        assert!(
            matches!(effects.as_slice(), [Effect::Send { card: Some(c), .. }] if *c == id),
            "{effects:?}"
        );
    }

    #[test]
    fn shared_checkout_names_both_windows() {
        let c = card(1, "/a", CardKind::Review(ReviewCard::default()), 0);
        let one = [
            agent("%1", 1, "api", "/a", true),
            agent("%2", 2, "web", "/b", true),
        ];
        assert_eq!(shared_checkout_warning(&c, &one), None);
        let two = [
            agent("%1", 1, "api", "/a", true),
            agent("%3", 3, "tests", "/a", false),
        ];
        assert_eq!(
            shared_checkout_warning(&c, &two).unwrap(),
            "shared checkout: diff may mix work from windows api and tests"
        );
    }

    fn activity(effects: &[Effect]) -> Vec<&serde_json::Value> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::LogActivity(v) => Some(v),
                _ => None,
            })
            .collect()
    }

    fn down(t: Instant) -> Msg {
        Msg::Key(KeyEvent::from(KeyCode::Down), t)
    }

    fn review_at(checkout: &str) -> Card {
        card(1, checkout, CardKind::Review(ReviewCard::default()), 0)
    }

    #[test]
    fn the_activity_log_is_off_unless_turned_on() {
        let mut a = app();
        a.queue.push(review_at("/a"));
        assert!(activity(&a.update(down(Instant::now()))).is_empty());
    }

    #[test]
    fn the_activity_log_writes_a_line_a_minute_for_a_card() {
        let mut a = app();
        a.config.activity_log = true;
        a.queue.push(review_at("/a"));
        let t0 = Instant::now();
        assert_eq!(
            activity(&a.update(down(t0))),
            [&serde_json::json!({"checkout": "/a", "card": "review"})]
        );
        assert!(activity(&a.update(down(t0 + Duration::from_secs(59)))).is_empty());
        assert_eq!(
            activity(&a.update(down(t0 + Duration::from_secs(60)))).len(),
            1
        );
    }

    #[test]
    fn the_activity_log_skips_keys_with_no_card() {
        let mut a = app();
        a.config.activity_log = true;
        assert!(activity(&a.update(down(Instant::now()))).is_empty());
    }
}
