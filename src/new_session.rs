//! `N`: a new agent session, in the project in front of you or, after
//! Ctrl-O, in a folder you pick or name. Pure: no I/O.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Effect, Overlay};
use crate::model::AgentKind;
use crate::ui::input::{InputEvent, TextInput};

/// What a new session should start on, which agent runs it, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSessionDraft {
    /// Where it starts. May begin with `~`, which the runtime expands.
    pub dir: PathBuf,
    pub name: String,
    /// `dir` was typed and is not there yet: it is made on start.
    pub new: bool,
    /// Tab: start it in a git worktree of its own.
    pub worktree: bool,
    pub input: TextInput,
    /// Ctrl-O: choosing another folder.
    pub folder: Option<FolderPick>,
    /// Ctrl-T: the agent that runs it, from the configured one.
    pub agent: AgentKind,
}

impl NewSessionDraft {
    pub fn new(dir: PathBuf, name: String, agent: AgentKind) -> Self {
        NewSessionDraft {
            agent,
            dir,
            name,
            new: false,
            worktree: false,
            input: TextInput::single_line(),
            folder: None,
        }
    }
}

/// The folder being typed, with the folders that match it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderPick {
    pub input: TextInput,
    /// The last listing to arrive; it may be for text since changed.
    pub listing: Option<DirListing>,
    /// The match chosen with the arrows; none until one is pressed.
    pub cursor: Option<usize>,
}

impl FolderPick {
    /// The listing, when it is for the text as it stands.
    pub fn listing(&self) -> Option<&DirListing> {
        self.listing
            .as_ref()
            .filter(|l| l.typed == self.input.text())
    }
}

/// What the runtime found for a typed folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirListing {
    pub typed: String,
    /// Folders beside the last part typed whose names start with it.
    pub names: Vec<String>,
    /// The text as typed is a folder already.
    pub exists: bool,
}

/// `typed` as a path: as written when absolute or under `~`, else inside
/// `base`.
pub fn resolve(typed: &str, base: &Path) -> PathBuf {
    if typed.starts_with('/') || typed == "~" || typed.starts_with("~/") {
        PathBuf::from(typed)
    } else {
        base.join(typed)
    }
}

/// The folder that holds `dir`, as a folder box starts on it: its
/// neighbours are the likeliest pick.
pub fn parent_typed(dir: &Path) -> String {
    match dir.parent() {
        Some(p) if p != Path::new("/") => format!("{}/", p.display()),
        _ => "/".to_string(),
    }
}

/// `typed` with its last part replaced by `name`, ready for the next part.
fn completed(typed: &str, name: &str) -> String {
    let keep = typed.rfind('/').map_or(0, |i| i + 1);
    format!("{}{name}/", &typed[..keep])
}

impl App {
    /// `N`: the box for a new session's first prompt.
    pub(crate) fn open_new_session(&mut self, dir: PathBuf, name: String) {
        let draft = NewSessionDraft::new(dir, name, self.starts);
        self.overlay = Some(Overlay::NewSession(draft));
    }

    /// Enter starts the session, with the text as its first prompt if any;
    /// Tab puts it in a worktree; Ctrl-T picks the next agent; Ctrl-O picks
    /// its folder; Esc keeps things as they were.
    pub(crate) fn on_new_session_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::NewSession(draft)) = &mut self.overlay else {
            return Vec::new();
        };
        if draft.folder.is_some() {
            return on_folder_key(draft, key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::Tab {
            if !draft.agent.makes_worktrees() {
                let name = draft.agent.product();
                self.set_status(format!("{name} cannot start in a worktree of its own"));
            } else {
                draft.worktree = !draft.worktree;
            }
            return Vec::new();
        }
        if key.code == KeyCode::Char('t') && ctrl {
            let all = AgentKind::ALL;
            let at = all.iter().position(|a| *a == draft.agent).unwrap_or(0);
            draft.agent = all[(at + 1) % all.len()];
            if !draft.agent.makes_worktrees() {
                draft.worktree = false;
            }
            return Vec::new();
        }
        if key.code == KeyCode::Char('o') && ctrl {
            let typed = parent_typed(&draft.dir);
            draft.folder = Some(FolderPick::new(&typed));
            return vec![Effect::ListDirs {
                typed,
                base: draft.dir.clone(),
            }];
        }
        let text = match draft.input.handle_key(key) {
            InputEvent::Editing => return Vec::new(),
            InputEvent::Cancel => None,
            InputEvent::Submit(text) => Some(text),
        };
        let Some(Overlay::NewSession(draft)) = self.overlay.take() else {
            return Vec::new();
        };
        let Some(text) = text else {
            return Vec::new();
        };
        let place = match (draft.worktree, draft.new) {
            (true, _) => "a new worktree of ",
            (false, true) => "the new folder ",
            (false, false) => "",
        };
        self.set_status(format!(
            "Started a {} session in {place}{}",
            draft.agent.product(),
            draft.name
        ));
        let prompt = Some(text.trim().to_string()).filter(|t| !t.is_empty());
        vec![Effect::NewSession {
            agent: draft.agent,
            dir: draft.dir,
            prompt,
            worktree: draft.worktree,
        }]
    }

    /// A session just started asks to trust its folder. The trust box
    /// opens once no other box is open, since one may hold something being
    /// typed.
    pub(crate) fn on_trust_asked(&mut self, pane: String, dir: PathBuf) {
        self.pending_trust.push_back((pane, dir));
    }

    /// y or Enter trusts the folder and the session starts; n, q or Esc
    /// closes the session; a trusts every folder waiting. The next waiting
    /// folder, if any, is asked about next.
    pub(crate) fn on_trust_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let effects = match key.code {
            KeyCode::Char('a') => {
                let n = self.pending_trust.len();
                self.set_status(format!("Trusted {n} folders: Claude is starting in each"));
                self.pending_trust
                    .drain(..)
                    .map(|(pane, _)| Effect::TrustFolder { pane })
                    .collect()
            }
            KeyCode::Char('y') | KeyCode::Enter => {
                let Some((pane, dir)) = self.pending_trust.pop_front() else {
                    return Vec::new();
                };
                self.set_status(format!("Trusted {}: Claude is starting", dir.display()));
                vec![Effect::TrustFolder { pane }]
            }
            KeyCode::Char('n' | 'q') | KeyCode::Esc => {
                let Some((pane, dir)) = self.pending_trust.pop_front() else {
                    return Vec::new();
                };
                self.set_status(format!(
                    "Did not trust {}: closed the session",
                    dir.display()
                ));
                vec![Effect::ClosePane { pane }]
            }
            _ => return Vec::new(),
        };
        if self.pending_trust.is_empty() {
            self.overlay = None;
        }
        effects
    }

    /// The folders matching what is typed, from the runtime.
    pub(crate) fn on_dirs(&mut self, listing: DirListing) {
        match &mut self.overlay {
            Some(Overlay::NewSession(NewSessionDraft {
                folder: Some(pick), ..
            }))
            | Some(Overlay::Workspace(crate::workspace::WorkspaceDraft {
                stage: crate::workspace::Stage::Folder(pick),
                ..
            })) => pick.listing = Some(listing),
            _ => {}
        }
    }
}

/// What a key did in a folder box.
#[derive(Debug, PartialEq, Eq)]
pub enum FolderKey {
    /// Nothing for the box's owner to do.
    Stay,
    /// The text changed: list the folders matching it.
    List(String),
    /// Esc: leave the folder as it was.
    Cancel,
    /// Enter: the folder as typed or chosen, without a trailing `/`, and
    /// whether it is not there yet. Empty when nothing was typed.
    Chosen { typed: String, new: bool },
}

impl FolderPick {
    pub fn new(typed: &str) -> Self {
        FolderPick {
            input: TextInput::single_line_with(typed),
            listing: None,
            cursor: None,
        }
    }

    /// Tab completes the chosen match (the first, until the arrows choose
    /// another); Enter takes the chosen match, or the text as typed.
    pub fn on_key(&mut self, key: KeyEvent) -> FolderKey {
        let before = self.input.text();
        let names = self.listing().map_or_else(Vec::new, |l| l.names.clone());
        match key.code {
            KeyCode::Tab => {
                if let Some(name) = names.get(self.cursor.unwrap_or(0)) {
                    self.input = TextInput::single_line_with(&completed(&before, name));
                }
            }
            KeyCode::Up => {
                self.cursor = Some(self.cursor.unwrap_or(0).saturating_sub(1));
                return FolderKey::Stay;
            }
            KeyCode::Down => {
                let next = self.cursor.map_or(0, |c| c + 1);
                self.cursor = Some(next.min(names.len().saturating_sub(1)));
                return FolderKey::Stay;
            }
            _ => match self.input.handle_key(key) {
                InputEvent::Editing => {}
                InputEvent::Cancel => return FolderKey::Cancel,
                InputEvent::Submit(text) => {
                    let chosen = self.cursor.and_then(|c| names.get(c));
                    let (typed, new) = match chosen {
                        Some(name) => (completed(&text, name), false),
                        None => (text, self.listing().is_some_and(|l| !l.exists)),
                    };
                    let typed = typed.trim();
                    let typed = match typed.trim_end_matches('/') {
                        "" if typed.starts_with('/') => "/",
                        t => t,
                    };
                    return FolderKey::Chosen {
                        typed: typed.to_string(),
                        new,
                    };
                }
            },
        }
        let typed = self.input.text();
        if typed == before {
            return FolderKey::Stay;
        }
        self.cursor = None;
        FolderKey::List(typed)
    }
}

/// Keys while picking the new session's folder: Esc goes back to the
/// prompt with the folder as it was.
fn on_folder_key(draft: &mut NewSessionDraft, key: KeyEvent) -> Vec<Effect> {
    let Some(pick) = draft.folder.as_mut() else {
        return Vec::new();
    };
    match pick.on_key(key) {
        FolderKey::Stay => Vec::new(),
        FolderKey::List(typed) => vec![Effect::ListDirs {
            typed,
            base: draft.dir.clone(),
        }],
        FolderKey::Cancel => {
            draft.folder = None;
            Vec::new()
        }
        FolderKey::Chosen { typed, new } => {
            draft.folder = None;
            if !typed.is_empty() {
                draft.dir = resolve(&typed, &draft.dir);
                draft.name = draft
                    .dir
                    .file_name()
                    .map_or_else(|| typed.clone(), |n| n.to_string_lossy().into_owned());
                draft.new = new;
            }
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DirListing, resolve};
    use crate::app::tests::{agent, ctrl, key};
    use crate::app::{App, Effect, Msg, Overlay};
    use crate::config::Config;
    use crate::theme::builtin_themes;
    use crossterm::event::{KeyCode, KeyEvent};
    use std::path::Path;
    use std::time::Instant;

    fn press(a: &mut App, code: KeyCode) -> Vec<Effect> {
        a.update(Msg::Key(KeyEvent::from(code), Instant::now()))
    }

    fn typed(a: &App) -> String {
        match &a.overlay {
            Some(Overlay::NewSession(d)) => d.folder.as_ref().unwrap().input.text(),
            other => panic!("no folder box: {other:?}"),
        }
    }

    fn listing(typed: &str, names: &[&str], exists: bool) -> Msg {
        Msg::Dirs(DirListing {
            typed: typed.into(),
            names: names.iter().map(|n| n.to_string()).collect(),
            exists,
        })
    }

    fn app() -> App {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a.update(key('N'));
        a
    }

    #[test]
    fn ctrl_o_picks_a_neighbouring_folder_with_tab_and_the_arrows() {
        let mut a = app();
        let list = |typed: &str| {
            vec![Effect::ListDirs {
                typed: typed.into(),
                base: "/w/api".into(),
            }]
        };
        // It opens on the folder holding the project.
        assert_eq!(a.update(ctrl('o')), list("/w/"));
        a.update(listing("/w/", &["api", "web", "worker"], true));
        // Typing narrows; a listing for older text is not used.
        assert_eq!(a.update(key('w')), list("/w/w"));
        assert!(press(&mut a, KeyCode::Tab).is_empty(), "stale listing");
        a.update(listing("/w/w", &["web", "worker"], false));
        // Tab completes the first match, the arrows choose another.
        assert_eq!(press(&mut a, KeyCode::Tab), list("/w/web/"));
        assert_eq!(typed(&a), "/w/web/");
        a.update(listing("/w/web/", &["src", "tests"], true));
        assert!(press(&mut a, KeyCode::Down).is_empty());
        assert!(press(&mut a, KeyCode::Down).is_empty());
        assert!(press(&mut a, KeyCode::Down).is_empty(), "stops at the last");
        // Enter takes the chosen match and goes back to the prompt.
        assert!(press(&mut a, KeyCode::Enter).is_empty());
        let Some(Overlay::NewSession(d)) = &a.overlay else {
            panic!("the box closed");
        };
        assert_eq!(d.folder, None);
        assert_eq!(
            (d.dir.as_path(), d.name.as_str()),
            (Path::new("/w/web/tests"), "tests")
        );
        assert!(!d.new);
        assert_eq!(
            press(&mut a, KeyCode::Enter),
            [Effect::NewSession {
                agent: crate::model::AgentKind::Claude,
                dir: "/w/web/tests".into(),
                prompt: None,
                worktree: false,
            }]
        );
    }

    #[test]
    fn a_folder_that_is_not_there_is_named_and_made_on_start() {
        let mut a = app();
        a.update(ctrl('o'));
        for c in "scratch/".chars() {
            a.update(key(c));
        }
        a.update(listing("/w/scratch/", &[], false));
        assert!(press(&mut a, KeyCode::Enter).is_empty());
        let Some(Overlay::NewSession(d)) = &a.overlay else {
            panic!("the box closed");
        };
        assert_eq!(d.dir, Path::new("/w/scratch"));
        assert!(d.new);
        for c in "try it".chars() {
            a.update(key(c));
        }
        assert_eq!(
            press(&mut a, KeyCode::Enter),
            [Effect::NewSession {
                agent: crate::model::AgentKind::Claude,
                dir: "/w/scratch".into(),
                prompt: Some("try it".into()),
                worktree: false,
            }]
        );
        assert!(a.status_text().unwrap().contains("the new folder scratch"));
    }

    #[test]
    fn each_box_names_its_keys_along_its_bottom() {
        let mut a = app();
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(
            screen.contains(
                "Enter start  Ctrl-T Codex instead  Ctrl-O other folder  Tab own worktree"
            ),
            "{screen}"
        );
        a.update(ctrl('o'));
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(
            screen.contains("Enter use it  Tab complete  ↑/↓ choose"),
            "{screen}"
        );
    }

    #[test]
    fn ctrl_t_picks_the_agent_and_only_claude_and_codex_have_worktrees() {
        use crate::model::AgentKind;
        let mut a = app();
        let agent = |a: &App| match &a.overlay {
            Some(Overlay::NewSession(d)) => (d.agent, d.worktree),
            _ => panic!("the box closed"),
        };
        assert_eq!(agent(&a), (AgentKind::Claude, false));
        press(&mut a, KeyCode::Tab);
        a.update(ctrl('t'));
        assert_eq!(
            agent(&a),
            (AgentKind::Codex, true),
            "Codex keeps the worktree"
        );
        a.update(ctrl('t'));
        assert_eq!(agent(&a), (AgentKind::Antigravity, false));
        press(&mut a, KeyCode::Tab);
        assert_eq!(agent(&a), (AgentKind::Antigravity, false));
        assert!(a.status_text().unwrap().contains("worktree"));
        a.update(ctrl('t'));
        press(&mut a, KeyCode::Tab);
        assert_eq!(agent(&a), (AgentKind::Pi, false));
        assert!(a.status_text().unwrap().starts_with("Pi cannot"));
        a.update(ctrl('t'));
        a.update(ctrl('t'));
        assert_eq!(
            agent(&a).0,
            AgentKind::Codex,
            "round to Claude Code, then Codex"
        );
        assert_eq!(
            press(&mut a, KeyCode::Enter),
            [Effect::NewSession {
                agent: AgentKind::Codex,
                dir: "/w/api".into(),
                prompt: None,
                worktree: false,
            }]
        );
        assert_eq!(a.status_text(), Some("Started a Codex session in api"));
    }

    #[test]
    fn esc_in_the_folder_box_keeps_the_folder_and_the_prompt() {
        let mut a = app();
        a.update(key('x'));
        a.update(ctrl('o'));
        a.update(key('q'));
        assert!(press(&mut a, KeyCode::Esc).is_empty());
        let Some(Overlay::NewSession(d)) = &a.overlay else {
            panic!("the box closed");
        };
        assert_eq!(
            (d.dir.as_path(), d.input.text().as_str()),
            (Path::new("/w/api"), "x")
        );
    }

    #[test]
    fn ctrl_q_closes_the_whole_box_from_the_folder_step() {
        let mut a = app();
        a.update(key('x'));
        a.update(ctrl('o'));
        assert!(a.update(ctrl('q')).is_empty());
        assert_eq!(a.overlay, None, "Esc only steps back; Ctrl-Q closes");
    }

    #[test]
    fn a_folder_claude_asks_to_trust_is_answered_in_aq() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        let asked = || Msg::TrustAsked {
            pane: "%9".into(),
            dir: "/w/new".into(),
        };
        a.update(asked());
        assert!(a.update(key('j')).is_empty(), "other keys do nothing");
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(screen.contains("/w/new"), "{screen}");
        assert_eq!(
            a.update(key('y')),
            [Effect::TrustFolder { pane: "%9".into() }]
        );
        assert_eq!(a.overlay, None);
        a.update(asked());
        assert_eq!(
            press(&mut a, KeyCode::Esc),
            [Effect::ClosePane { pane: "%9".into() }]
        );
        assert!(a.status_text().unwrap().contains("closed the session"));
    }

    #[test]
    fn a_trust_question_waits_for_an_open_box_to_close() {
        let mut a = app();
        a.update(key('x'));
        a.update(Msg::TrustAsked {
            pane: "%9".into(),
            dir: "/w/new".into(),
        });
        assert!(matches!(a.overlay, Some(Overlay::NewSession(_))));
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.overlay, Some(Overlay::Trust));
    }

    #[test]
    fn several_trust_questions_are_asked_in_turn_or_all_at_once() {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        for (pane, dir) in [("%1", "/w/a"), ("%2", "/w/b"), ("%3", "/w/c")] {
            a.update(Msg::TrustAsked {
                pane: pane.into(),
                dir: dir.into(),
            });
        }
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(screen.contains("Trust this folder? 1 of 3"), "{screen}");
        assert!(screen.contains("/w/a"), "{screen}");
        assert_eq!(
            a.update(key('n')),
            [Effect::ClosePane { pane: "%1".into() }]
        );
        let screen = crate::ui::tests::render(&a, 120, 30);
        assert!(
            screen.contains("1 of 2") && screen.contains("/w/b"),
            "{screen}"
        );
        assert_eq!(
            a.update(key('a')),
            [
                Effect::TrustFolder { pane: "%2".into() },
                Effect::TrustFolder { pane: "%3".into() },
            ]
        );
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn typed_folders_are_absolute_under_home_or_inside_the_project() {
        let base = Path::new("/w/api");
        assert_eq!(resolve("/srv/x", base), Path::new("/srv/x"));
        assert_eq!(resolve("~/code", base), Path::new("~/code"));
        assert_eq!(resolve("~", base), Path::new("~"));
        assert_eq!(resolve("sub/dir", base), Path::new("/w/api/sub/dir"));
        assert_eq!(resolve("~x", base), Path::new("/w/api/~x"));
    }
}
