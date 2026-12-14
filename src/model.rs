use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub use crate::choice::ChoiceCard;
pub use crate::permission::PermissionCard;
pub use crate::question::QuestionCard;
pub use crate::quiz::QuizCard;
pub use crate::review::ReviewCard;
pub use crate::shell::ShellCard;
pub use crate::step::StepCard;
pub use crate::tell::TellCard;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Review,
    Step,
    Quiz,
    /// Nothing is checked: the agent just codes.
    Vibe,
}

/// Worktree root, canonicalised.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Checkout(pub PathBuf);

impl Checkout {
    /// Canonicalises `path`; falls back to the path as given if it does not exist.
    pub fn new(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        Checkout(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()))
    }
}

/// Which coding agent a session runs.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    Antigravity,
    Pi,
}

impl AgentKind {
    pub const ALL: [AgentKind; 4] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Antigravity,
        AgentKind::Pi,
    ];

    /// Its name as shown to the user.
    pub fn name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude",
            AgentKind::Codex => "Codex",
            AgentKind::Antigravity => "Antigravity",
            AgentKind::Pi => "Pi",
        }
    }

    /// The program's name, where it and not its model is meant.
    pub fn product(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            other => other.name(),
        }
    }

    /// The command that starts it.
    pub fn program(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Antigravity => "agy",
            AgentKind::Pi => "pi",
        }
    }

    /// Whether it can start in a git worktree of its own.
    pub fn makes_worktrees(self) -> bool {
        matches!(self, AgentKind::Claude | AgentKind::Codex)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AgentId {
    /// tmux pane id, like `%54`.
    pub pane: String,
    pub pid: u32,
}

impl AgentId {
    /// A card's agent when no known session matches: its window shows as "?".
    pub fn unknown() -> Self {
        AgentId {
            pane: "?".into(),
            pid: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardKind {
    Review(ReviewCard),
    Step(Box<StepCard>),
    ShellChange(ShellCard),
    Quiz(QuizCard),
    Permission(PermissionCard),
    /// The session's last message asks for an answer.
    Question(QuestionCard),
    /// Claude's option menu, waiting on its hook for an answer.
    Choice(ChoiceCard),
    /// `aq tell`: a session's message to another, for you to approve.
    Tell(TellCard),
    /// A menu of Claude Code's own on a session's screen.
    Menu(crate::menu::MenuCard),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    pub checkout: Checkout,
    pub agent: AgentId,
    pub created: SystemTime,
    pub kind: CardKind,
}
