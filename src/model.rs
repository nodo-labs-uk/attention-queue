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
    /// An agent of another provider reviews each finished turn.
    Peer,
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
            AgentKind::Codex => "Codex",
            AgentKind::Antigravity => "Antigravity",
            AgentKind::Pi => "Pi",
        }
    }

    // What each agent can do. Each is a match naming every agent, with no
    // catch-all, so a new agent does not compile until each is decided.

    /// The key that picks it in `F`'s menu.
    pub fn handoff_key(self) -> char {
        match self {
            AgentKind::Claude => 'c',
            AgentKind::Codex => 'x',
            AgentKind::Antigravity => 'a',
            AgentKind::Pi => 'p',
        }
    }

    /// Whether it can be the agent new sessions start with and whose
    /// models write aq's summaries. aq cannot ask Antigravity's models.
    pub fn can_be_default(self) -> bool {
        match self {
            AgentKind::Claude | AgentKind::Codex | AgentKind::Pi => true,
            AgentKind::Antigravity => false,
        }
    }

    /// Whether it lists its own sessions (`claude agents`), so aq needs no
    /// record of them from its hooks.
    pub fn lists_own_sessions(self) -> bool {
        match self {
            AgentKind::Claude => true,
            AgentKind::Codex | AgentKind::Antigravity | AgentKind::Pi => false,
        }
    }

    /// Whether it has Claude Code's own commands and screen: `/btw`,
    /// `/model`, `/mcp`, permission modes, and the footer and suggestion
    /// aq reads from its screen.
    pub fn has_claude_code_ui(self) -> bool {
        match self {
            AgentKind::Claude => true,
            AgentKind::Codex | AgentKind::Antigravity | AgentKind::Pi => false,
        }
    }

    /// Whether a new session of it is worth listing from its screen
    /// before its hooks have run: Codex's run only from its first prompt.
    pub fn listed_from_screen(self) -> bool {
        match self {
            AgentKind::Codex => true,
            AgentKind::Claude | AgentKind::Antigravity | AgentKind::Pi => false,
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
        match self {
            AgentKind::Claude | AgentKind::Codex => true,
            AgentKind::Antigravity | AgentKind::Pi => false,
        }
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
    /// The session says it is logged out.
    Login(crate::login::LoginCard),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub id: u64,
    pub checkout: Checkout,
    pub agent: AgentId,
    pub created: SystemTime,
    pub kind: CardKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_agent_has_its_own_key_and_is_in_the_docs() {
        let keys: std::collections::BTreeSet<char> =
            AgentKind::ALL.iter().map(|a| a.handoff_key()).collect();
        assert_eq!(
            keys.len(),
            AgentKind::ALL.len(),
            "two agents share an F key"
        );
        let readme = include_str!("../README.md").to_lowercase();
        let works_with = readme
            .lines()
            .find(|l| l.starts_with("works with"))
            .expect("the README's \"Works with\" line");
        let table = include_str!("../book/src/agents.md")
            .lines()
            .find(|l| l.starts_with("| | "))
            .expect("the book's table of agents")
            .to_lowercase();
        for a in AgentKind::ALL {
            let name = a.product().to_lowercase();
            assert!(
                works_with.contains(&name),
                "the README does not name {name}"
            );
            assert!(
                table.contains(&name),
                "the book's agents table has no {name}"
            );
        }
    }
}
