//! `F4`: the settings window. A row per setting in `config.toml`; choosing
//! a value saves it at once.

use crossterm::event::{KeyCode, KeyEvent};

use crate::app::{App, Effect, Overlay};
use crate::config::MergeMethod;
use crate::model::AgentKind;
use crate::ui::input::{InputEvent, TextInput};

/// The settings window: the row the cursor is on, and a number being typed
/// for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsView {
    pub row: usize,
    pub typing: Option<TextInput>,
}

/// A setting the window shows, in the order it shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Theme,
    Agent,
    ShowKeys,
    HideFiles,
    ReadWpm,
    Notifications,
    ActivityLog,
    ActivityLogDays,
    MergeMethod,
    PeerReviewer,
    PeerRounds,
    TypedKept,
}

pub const SETTINGS: [Setting; 12] = [
    Setting::Theme,
    Setting::Agent,
    Setting::ShowKeys,
    Setting::HideFiles,
    Setting::ReadWpm,
    Setting::Notifications,
    Setting::ActivityLog,
    Setting::ActivityLogDays,
    Setting::MergeMethod,
    Setting::PeerReviewer,
    Setting::PeerRounds,
    Setting::TypedKept,
];

/// The agents the agent row offers; `None` is the one found installed.
fn agents_offered() -> Vec<Option<AgentKind>> {
    std::iter::once(None)
        .chain(
            AgentKind::ALL
                .into_iter()
                .filter(|a| a.can_be_default())
                .map(Some),
        )
        .collect()
}

/// The reviewers the peer row offers; `None` is one of another provider.
fn reviewers_offered() -> impl Iterator<Item = Option<AgentKind>> {
    std::iter::once(None).chain(crate::peer::REVIEWERS.map(Some))
}

const ROUNDS: [u32; 3] = [1, 2, 3];
const WPM_PRESETS: [u32; 4] = [250, 350, 500, 750];
const DAYS_PRESETS: [u32; 4] = [1, 7, 30, 90];
const TYPED_PRESETS: [u32; 4] = [0, 10, 25, 50];

impl Setting {
    pub fn label(self) -> &'static str {
        match self {
            Setting::Theme => "Theme",
            Setting::Agent => "Agent for new sessions",
            Setting::ShowKeys => "Keys row",
            Setting::HideFiles => "File list on reviews",
            Setting::ReadWpm => "Reading speed (wpm)",
            Setting::Notifications => "Desktop notifications",
            Setting::ActivityLog => "Activity log",
            Setting::ActivityLogDays => "Keep activity (days)",
            Setting::MergeMethod => "Merge PRs by",
            Setting::PeerReviewer => "Peer reviewer",
            Setting::PeerRounds => "Peer rounds",
            Setting::TypedKept => "Ctrl-P texts kept",
        }
    }

    /// The bounds of a setting typed as a number.
    fn range(self) -> Option<(u32, u32)> {
        match self {
            Setting::ReadWpm => Some((crate::reader::MIN_WPM, crate::reader::MAX_WPM)),
            Setting::ActivityLogDays => Some((1, 3650)),
            Setting::TypedKept => Some((0, 1000)),
            _ => None,
        }
    }

    fn presets(self) -> &'static [u32] {
        match self {
            Setting::ReadWpm => &WPM_PRESETS,
            Setting::ActivityLogDays => &DAYS_PRESETS,
            Setting::TypedKept => &TYPED_PRESETS,
            _ => &[],
        }
    }
}

impl App {
    /// The values `setting` offers, and which of them is set. A number
    /// typed that is not a preset is offered after the presets.
    pub fn setting_values(&self, setting: Setting) -> (Vec<String>, usize) {
        let on_off = |on: bool, yes: &str, no: &str| (vec![no.into(), yes.into()], usize::from(on));
        match setting {
            Setting::Theme => (
                self.themes.iter().map(|t| t.name.clone()).collect(),
                self.theme_idx,
            ),
            Setting::Agent => (
                agents_offered()
                    .iter()
                    .map(|a| a.map_or("installed one".into(), |a| a.product().into()))
                    .collect(),
                agents_offered()
                    .iter()
                    .position(|a| *a == self.config.agent)
                    .unwrap_or(0),
            ),
            Setting::ShowKeys => on_off(self.config.show_keys, "shown", "hidden"),
            Setting::HideFiles => on_off(!self.config.hide_files, "shown", "hidden"),
            Setting::Notifications => on_off(self.config.notifications, "on", "off"),
            Setting::ActivityLog => on_off(self.config.activity_log, "on", "off"),
            Setting::MergeMethod => (
                MergeMethod::ALL.iter().map(|m| m.name().into()).collect(),
                MergeMethod::ALL
                    .iter()
                    .position(|m| *m == self.config.merge_method)
                    .unwrap_or(0),
            ),
            Setting::PeerReviewer => (
                reviewers_offered()
                    .map(|a| a.map_or("automatic".into(), |a| a.product().into()))
                    .collect(),
                reviewers_offered()
                    .position(|a| a == self.config.peer_reviewer)
                    .unwrap_or(0),
            ),
            Setting::PeerRounds => (
                ROUNDS.iter().map(u32::to_string).collect(),
                ROUNDS
                    .iter()
                    .position(|n| *n >= self.config.peer_rounds)
                    .unwrap_or(ROUNDS.len() - 1),
            ),
            Setting::ReadWpm | Setting::ActivityLogDays | Setting::TypedKept => {
                let now = self.number(setting);
                let mut values: Vec<u32> = setting.presets().to_vec();
                if !values.contains(&now) {
                    values.push(now);
                }
                let at = values.iter().position(|v| *v == now).unwrap_or(0);
                (values.iter().map(u32::to_string).collect(), at)
            }
        }
    }

    fn number(&self, setting: Setting) -> u32 {
        match setting {
            Setting::ReadWpm => self.config.read_wpm,
            Setting::TypedKept => self.config.typed_kept,
            _ => self.config.activity_log_days,
        }
    }

    /// Sets `setting` to its value at `index` in `setting_values`.
    fn set_value(&mut self, setting: Setting, index: usize) {
        match setting {
            Setting::Theme => {
                self.theme_idx = index;
                self.config.theme = self.theme().name.clone();
            }
            Setting::Agent => {
                self.config.agent = agents_offered().get(index).copied().flatten();
                self.set_status("The agent changes when aq starts again");
            }
            Setting::ShowKeys => self.config.show_keys = index == 1,
            Setting::HideFiles => self.config.hide_files = index == 0,
            Setting::Notifications => self.config.notifications = index == 1,
            Setting::ActivityLog => self.config.activity_log = index == 1,
            Setting::MergeMethod => self.config.merge_method = MergeMethod::ALL[index],
            Setting::PeerReviewer => {
                self.config.peer_reviewer = reviewers_offered().nth(index).flatten();
            }
            Setting::PeerRounds => self.config.peer_rounds = ROUNDS[index],
            Setting::ReadWpm | Setting::ActivityLogDays | Setting::TypedKept => {
                let (values, _) = self.setting_values(setting);
                if let Some(n) = values.get(index).and_then(|v| v.parse().ok()) {
                    self.set_number(setting, n);
                }
            }
        }
    }

    fn set_number(&mut self, setting: Setting, n: u32) {
        match setting {
            Setting::ReadWpm => self.config.read_wpm = n,
            Setting::TypedKept => {
                self.config.typed_kept = n;
                self.trim_typed();
            }
            _ => self.config.activity_log_days = n,
        }
    }

    /// `F4`, from anywhere no text is being typed.
    pub(crate) fn open_settings(&mut self) {
        self.overlay = Some(Overlay::Settings(SettingsView {
            row: 0,
            typing: None,
        }));
    }

    pub(crate) fn on_settings_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Settings(view)) = &mut self.overlay else {
            return Vec::new();
        };
        let setting = SETTINGS[view.row];
        if let Some(input) = &mut view.typing {
            match input.handle_key(key) {
                InputEvent::Editing => {}
                InputEvent::Cancel => view.typing = None,
                InputEvent::Submit(text) => {
                    let (lo, hi) = setting.range().unwrap_or((0, u32::MAX));
                    match text.trim().parse::<u32>() {
                        Ok(n) if (lo..=hi).contains(&n) => {
                            view.typing = None;
                            self.set_number(setting, n);
                            return vec![Effect::SaveConfig];
                        }
                        _ => self.set_status(format!("Type a number from {lo} to {hi}")),
                    }
                }
            }
            return Vec::new();
        }
        let step: isize = match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::F(4) => {
                self.overlay = None;
                return Vec::new();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                view.row = (view.row + 1).min(SETTINGS.len() - 1);
                return Vec::new();
            }
            KeyCode::Char('k') | KeyCode::Up => {
                view.row = view.row.saturating_sub(1);
                return Vec::new();
            }
            KeyCode::Enter if setting.range().is_some() => {
                view.typing = Some(TextInput::single_line());
                return Vec::new();
            }
            KeyCode::Char('l') | KeyCode::Right => 1,
            KeyCode::Char('h') | KeyCode::Left => -1,
            _ => return Vec::new(),
        };
        let (values, at) = self.setting_values(setting);
        let next = (at as isize + step).rem_euclid(values.len() as isize) as usize;
        self.set_value(setting, next);
        vec![Effect::SaveConfig]
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crossterm::event::KeyEvent;

    use super::*;
    use crate::app::Msg;
    use crate::app::tests::{app, key};

    fn press(a: &mut App, code: KeyCode) -> Vec<Effect> {
        a.update(Msg::Key(KeyEvent::from(code), Instant::now()))
    }

    #[test]
    fn f4_opens_settings_and_a_choice_saves_at_once() {
        let mut a = app();
        press(&mut a, KeyCode::F(4));
        assert!(matches!(a.overlay, Some(Overlay::Settings(_))));
        let before = a.config.theme.clone();
        assert_eq!(a.update(key('l')), [Effect::SaveConfig]);
        assert_ne!(a.config.theme, before);
        assert_eq!(a.theme().name, a.config.theme);
        // Down to the activity log, which turns on.
        for _ in 0..6 {
            a.update(key('j'));
        }
        assert!(!a.config.activity_log);
        assert_eq!(a.update(key('l')), [Effect::SaveConfig]);
        assert!(a.config.activity_log);
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn a_number_steps_through_presets_or_is_typed() {
        let mut a = app();
        press(&mut a, KeyCode::F(4));
        for _ in 0..7 {
            a.update(key('j'));
        }
        assert_eq!(a.config.activity_log_days, 7);
        a.update(key('l'));
        assert_eq!(a.config.activity_log_days, 30);
        press(&mut a, KeyCode::Enter);
        a.update(key('0'));
        assert!(
            press(&mut a, KeyCode::Enter).is_empty(),
            "0 is out of range"
        );
        assert_eq!(a.config.activity_log_days, 30);
        press(&mut a, KeyCode::Backspace);
        a.update(key('3'));
        assert_eq!(press(&mut a, KeyCode::Enter), [Effect::SaveConfig]);
        assert_eq!(a.config.activity_log_days, 3);
        // A typed value is offered after the presets.
        assert_eq!(
            a.setting_values(Setting::ActivityLogDays),
            (
                vec!["1".into(), "7".into(), "30".into(), "90".into(), "3".into()],
                4
            )
        );
    }

    #[test]
    fn the_agent_is_saved_for_the_next_start() {
        let mut a = app();
        press(&mut a, KeyCode::F(4));
        a.update(key('j'));
        a.update(key('l'));
        assert_eq!(a.config.agent, Some(AgentKind::Claude));
        assert!(a.status_text().unwrap().contains("starts again"));
        a.update(key('h'));
        assert_eq!(a.config.agent, None);
    }

    #[test]
    fn typed_kept_limits_the_text_ctrl_p_brings_back() {
        let mut a = app();
        assert_eq!(a.config.typed_kept, 10);
        a.typed = (0..12).map(|n| n.to_string()).collect();
        a.trim_typed();
        assert_eq!(
            a.typed.first().map(String::as_str),
            Some("2"),
            "the oldest go"
        );
        press(&mut a, KeyCode::F(4));
        for _ in 0..SETTINGS.len() {
            a.update(key('j'));
        }
        // 10 back to 0: nothing kept.
        assert_eq!(a.update(key('h')), [Effect::SaveConfig]);
        assert_eq!(a.config.typed_kept, 0);
        assert!(a.typed.is_empty());
        let screen = crate::ui::tests::render(&a, 100, 30);
        assert!(screen.contains("Ctrl-P texts kept"), "{screen}");
        assert!(screen.contains("Enter types a number"), "{screen}");
    }
}
