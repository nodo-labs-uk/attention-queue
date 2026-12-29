//! Desktop notifications: what each waiting card says in one, which cards
//! get one, and what an answer given on one does. `tray` shows them, here
//! or on the computer you reach this one from. Pure: no I/O.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::app::{App, Effect, Msg, Overlay, project_name};
use crate::flag::{Flag, FlagState};
use crate::ipc::HookReply;
use crate::items::Items;
use crate::model::{Card, CardKind};
use crate::permission::{DENY_DEFAULT, FLAG_DENY_DEFAULT, Gist, Held};
use crate::review::APPROVE_MESSAGE;
use crate::visible::visible_lines;

/// The most buttons a notification has: GNOME shows no more than three.
pub const MAX_BUTTONS: usize = 3;
/// Longest text of a notification, in characters.
const BODY_MAX: usize = 500;
/// Starts a notification whose numbered options do not fit: a number would
/// choose one you cannot see.
const TOO_LONG: &str = "The options are too long to show here: open aq to choose.";
/// Longest label on a button, in characters.
const BUTTON_MAX: usize = 40;
/// A question no longer than this is shown whole, not only the line that asks.
const WHOLE_QUESTION: usize = 300;
/// On a terminal that does not say when it has the focus, you count as at
/// aq for this long after a key.
const AFTER_KEY: Duration = Duration::from_secs(30);
/// With the focus on aq but nothing pressed for this long, you count as away.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// One card as a notification.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Notice {
    /// The card and a hash of all that is shown, so an answer only counts
    /// for exactly what you saw.
    pub id: String,
    pub title: String,
    pub body: String,
    pub buttons: Vec<String>,
    /// Whether an answer in your own words is taken.
    pub reply: bool,
}

/// What you did on a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    /// The button at this place in `Notice::buttons`.
    Button(usize),
    Text(String),
}

/// Who watches for notices, and what they have been given.
#[derive(Debug, Default)]
pub struct Notify {
    /// Whether the terminal has the focus; `None` until it says.
    focus: Option<bool>,
    /// When a key, a click or a paste last came.
    active: Option<Instant>,
    live: Vec<Notice>,
    /// Notices of cards you had in front of you in aq.
    seen: BTreeSet<String>,
    /// Requests waiting for the notices to differ from the ids they have.
    watchers: Vec<(u64, Vec<String>)>,
}

/// `text` made safe to show, at most `max` characters.
fn clean(text: &str, max: usize) -> String {
    let text = visible_lines(text.trim()).join("\n");
    if text.chars().count() <= max {
        return text;
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Choices as buttons when they all fit, else as numbered lines after
/// `body`, to be answered by number. A list that does not fit is left out.
fn choices(body: &mut Vec<String>, options: &[String], several: bool) -> Vec<String> {
    if !several && options.len() <= MAX_BUTTONS {
        return options.to_vec();
    }
    let shown = body.len();
    body.extend(
        options
            .iter()
            .enumerate()
            .map(|(i, o)| format!("{}. {o}", i + 1)),
    );
    if clean(&body.join("\n"), usize::MAX).chars().count() > BODY_MAX {
        body.truncate(shown);
        body.insert(0, TOO_LONG.into());
    }
    Vec::new()
}

/// The option a typed number names.
fn by_number(text: &str, options: usize) -> Option<usize> {
    let n: usize = text.trim().parse().ok()?;
    (1..=options).contains(&n).then(|| n - 1)
}

fn flag_lines(flag: &Flag) -> Vec<String> {
    [&flag.target, &flag.warning, &flag.summary]
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .cloned()
        .collect()
}

/// The names of `n` files, the first few in full.
fn files(names: &[String]) -> String {
    let more = names.len().saturating_sub(3);
    let mut out = names[..names.len() - more].join(", ");
    if more > 0 {
        out.push_str(&format!(" and {more} more"));
    }
    out
}

impl App {
    /// The card as a notification. `None` while its summary or flag is
    /// still being worked out, and for a card with nothing left to answer.
    fn notice(&self, card: &Card) -> Option<Notice> {
        if crate::tour::is_practice(card) || self.stale == Some(card.id) {
            return None;
        }
        let mut body: Vec<String> = Vec::new();
        let mut label = None;
        // Where the card is in its own questions, so the next is a new notice.
        let mut step = 0;
        let (buttons, reply): (Vec<String>, bool) = match &card.kind {
            CardKind::Permission(pc) => {
                // As on the card: a summary is enough to allow, and without
                // one the whole request must be read, which only aq shows.
                let allow = match (&pc.held, &pc.gist) {
                    (None, Gist::Pending) => return None,
                    (None, Gist::Done(s)) => {
                        body.push(s.clone());
                        true
                    }
                    (None, Gist::Failed(_)) => false,
                    (Some(Held::Flagged(f)), _) if f.pending => return None,
                    (Some(Held::Flagged(f)), _) => {
                        label = Some(f.label.clone());
                        body.extend(flag_lines(f));
                        !f.summary.trim().is_empty()
                    }
                    (Some(Held::Unchecked(why)), _) => {
                        body.push(format!("aq could not check this: {why}"));
                        false
                    }
                };
                // With a summary, the command itself shows only in aq.
                if !allow && !pc.is_plan() {
                    body.push(format!("{}: {}", pc.tool_name, pc.summary));
                }
                if !allow {
                    body.push("Open aq to read it all before allowing it.".into());
                }
                let buttons = if allow {
                    vec!["Allow".into(), "Deny".into()]
                } else {
                    vec!["Deny".into()]
                };
                (buttons, false)
            }
            CardKind::Choice(cc) => {
                match &cc.flag {
                    FlagState::Checking => return None,
                    FlagState::Flagged(f) => {
                        label = Some(f.label.clone());
                        body.extend(flag_lines(f));
                    }
                    FlagState::None => {}
                }
                let q = cc.current()?;
                step = cc.answers.len();
                body.push(q.question.clone());
                let options: Vec<String> = q.options.iter().map(|o| o.label.clone()).collect();
                (choices(&mut body, &options, q.multi), true)
            }
            CardKind::Question(q) => {
                match &q.flag {
                    FlagState::Checking => return None,
                    FlagState::Flagged(f) => {
                        label = Some(f.label.clone());
                        body.extend(flag_lines(f));
                    }
                    FlagState::None => {}
                }
                match &q.items {
                    Items::Listing => return None,
                    Items::Ready(list) => {
                        // Past the last item: only the check before sending is left.
                        let item = list.items.get(list.at)?;
                        step = list.at;
                        body.push(format!(
                            "{} of {}: {}",
                            list.at + 1,
                            list.items.len(),
                            item.text
                        ));
                        body.push(item.why.clone());
                        (choices(&mut body, &item.choices(), false), true)
                    }
                    Items::None => {
                        let whole = q.text.chars().count() <= WHOLE_QUESTION;
                        body.push(if whole { q.text.clone() } else { q.ask_line() });
                        let approve = q.asks() && q.approvable();
                        (
                            approve.then(|| "Approve".into()).into_iter().collect(),
                            true,
                        )
                    }
                }
            }
            CardKind::Menu(mc) => {
                if mc.picked {
                    return None;
                }
                body.extend(mc.menu.question.clone());
                (choices(&mut body, &mc.menu.options, false), false)
            }
            CardKind::Tell(tc) => {
                body.push(format!("From {}: {}", tc.from_name, tc.message.text));
                (vec!["Send".into(), "Drop".into()], false)
            }
            // The rest are answered by reading them, which takes aq.
            CardKind::Review(rc) => {
                let names: Vec<String> = rc
                    .files
                    .iter()
                    .filter_map(|f| f.new_path.as_ref().or(f.old_path.as_ref()))
                    .map(|p| p.display().to_string())
                    .collect();
                body.extend(rc.note.clone());
                body.push(format!("Changes to review: {}", files(&names)));
                (Vec::new(), false)
            }
            CardKind::Step(sc) => {
                body.extend(sc.description.clone());
                body.push(format!("{} {}", sc.tool_name, sc.path.display()));
                (Vec::new(), false)
            }
            CardKind::ShellChange(sc) => {
                body.push(format!("Files changed by: {}", sc.command));
                (Vec::new(), false)
            }
            CardKind::Quiz(_) => {
                body.push("Questions on the latest change are ready.".into());
                (Vec::new(), false)
            }
            CardKind::Login(lc) => {
                body.push(format!("{} is logged out.", lc.kind.product()));
                (Vec::new(), false)
            }
        };
        body.retain(|l| !l.trim().is_empty());
        let mut title = format!(
            "{} · {}",
            project_name(&card.checkout),
            crate::ui::kind_label(&card.kind)
        );
        if let Some(label) = label {
            title.push_str(&format!(" · {label}"));
        }
        let mut notice = Notice {
            id: String::new(),
            title: clean(&title, BODY_MAX).replace('\n', " "),
            body: clean(&body.join("\n"), BODY_MAX),
            buttons: buttons
                .iter()
                .map(|b| clean(b, BUTTON_MAX).replace('\n', " "))
                .collect(),
            reply,
        };
        let mut hash = DefaultHasher::new();
        (step, &notice).hash(&mut hash);
        notice.id = format!("{}-{:016x}", card.id, hash.finish());
        Some(notice)
    }

    /// Whether you are at aq, where a card needs no notification.
    fn at_aq(&self) -> bool {
        let idle = match (self.notify.active, self.now) {
            (Some(then), Some(now)) => now.saturating_duration_since(then),
            _ => return false,
        };
        match self.notify.focus {
            Some(true) => idle < IDLE,
            Some(false) => false,
            None => idle < AFTER_KEY,
        }
    }

    /// Notes what `msg` says about whether you are at aq.
    pub(crate) fn note_presence(&mut self, msg: &Msg) {
        match msg {
            Msg::Focus(on, t) => {
                self.notify.focus = Some(*on);
                self.notify.active = Some(*t);
            }
            Msg::Key(_, t) | Msg::Mouse { at: t, .. } | Msg::Paste(_, t) => {
                self.notify.active = Some(*t);
            }
            _ => {}
        }
    }

    /// `Notices` from a tray: answered once they differ from `have`.
    pub(crate) fn watch_notices(&mut self, req_id: u64, have: Vec<String>) {
        self.notify.watchers.push((req_id, have));
    }

    pub(crate) fn unwatch_notices(&mut self, req_id: u64) {
        self.notify.watchers.retain(|(id, _)| *id != req_id);
    }

    /// Brings the notices up to date after a message, and gives them to
    /// each tray whose own differ. A card you had in front of you in aq
    /// gets none; `pressed` is a key pressed on the card on screen.
    pub(crate) fn refresh_notices(&mut self, pressed: bool) -> Vec<Effect> {
        let all: Vec<(bool, Notice)> = if self.config.notifications {
            let current = self.queue.current().map(|c| c.id);
            self.queue
                .iter()
                .filter_map(|c| Some((Some(c.id) == current, self.notice(c)?)))
                .collect()
        } else {
            Vec::new()
        };
        let at_aq = self.at_aq();
        let looking = at_aq && (self.notify.focus == Some(true) || pressed);
        let notify = &mut self.notify;
        notify
            .seen
            .retain(|id| all.iter().any(|(_, n)| n.id == *id));
        if looking {
            notify
                .seen
                .extend(all.iter().filter(|(on, _)| *on).map(|(_, n)| n.id.clone()));
        }
        // One already shown stays until it is answered or seen here.
        let live: Vec<Notice> = all
            .into_iter()
            .map(|(_, n)| n)
            .filter(|n| !notify.seen.contains(&n.id))
            .filter(|n| !at_aq || notify.live.contains(n))
            .collect();
        notify.live = live;
        let live = &notify.live;
        let same = |have: &[String]| have.iter().eq(live.iter().map(|n| &n.id));
        let (waits, due): (Vec<_>, Vec<_>) = std::mem::take(&mut notify.watchers)
            .into_iter()
            .partition(|(_, have)| same(have));
        notify.watchers = waits;
        due.into_iter()
            .map(|(req_id, _)| Effect::Reply {
                req_id,
                decision: HookReply::Notices {
                    list: self.notify.live.clone(),
                },
            })
            .collect()
    }

    /// An answer given on notice `id`. It counts only while the card still
    /// says what the notice said.
    pub(crate) fn answer_notice(&mut self, id: &str, answer: Answer) -> (HookReply, Vec<Effect>) {
        let card = self
            .queue
            .iter()
            .find(|c| self.notice(c).is_some_and(|n| n.id == id))
            .cloned();
        let Some(card) = card else {
            return (
                note(false, "That card was answered or has changed since."),
                Vec::new(),
            );
        };
        // A box open in aq for this card goes with it.
        if matches!(&self.overlay, Some(Overlay::Deny(d)) if d.card == card.id)
            || matches!(&self.overlay, Some(Overlay::OwnAnswer(d)) if d.card == card.id)
        {
            self.overlay = None;
        }
        match self.act_on(&card, answer) {
            Some(effects) => (note(true, "Answered"), effects),
            None => (
                note(false, "That card does not take this answer."),
                Vec::new(),
            ),
        }
    }

    fn act_on(&mut self, card: &Card, answer: Answer) -> Option<Vec<Effect>> {
        let id = card.id;
        let text = match &answer {
            Answer::Text(t) if t.trim().is_empty() => return None,
            Answer::Text(t) => Some(t.trim().to_string()),
            Answer::Button(_) => None,
        };
        let button = match answer {
            Answer::Button(n) => Some(n),
            Answer::Text(_) => None,
        };
        let number = text.as_ref().is_some_and(|t| t.parse::<usize>().is_ok());
        if number && self.notice(card)?.body.starts_with(TOO_LONG) {
            return None;
        }
        match &card.kind {
            CardKind::Permission(pc) => {
                let buttons = self.notice(card)?.buttons;
                let decision = match buttons.get(button?)?.as_str() {
                    "Allow" => HookReply::Allow,
                    _ => HookReply::Deny {
                        reason: match pc.held {
                            Some(_) => FLAG_DENY_DEFAULT,
                            None => DENY_DEFAULT,
                        }
                        .into(),
                    },
                };
                Some(self.decide_permission(id, decision))
            }
            CardKind::Choice(cc) => {
                let options = &cc.current()?.options;
                let picked = match &text {
                    Some(t) => by_number(t, options.len()),
                    None => button,
                };
                let answer = match picked {
                    Some(n) => options.get(n)?.label.clone(),
                    None => text?,
                };
                Some(self.answer_choice(id, answer))
            }
            CardKind::Question(q) => {
                if let Items::Ready(list) = &q.items {
                    let item = list.items.get(list.at)?;
                    let picked = match &text {
                        // A number is a choice only where they are numbered.
                        Some(t) if item.choices().len() > MAX_BUTTONS => {
                            by_number(t, item.choices().len())
                        }
                        Some(_) => None,
                        None => button,
                    };
                    let answer = match picked {
                        Some(n) => item.answer_for(n)?,
                        None => text?,
                    };
                    return self.answer_and_send(id, answer);
                }
                let text = match (text, button) {
                    (Some(t), _) => t,
                    (None, Some(0)) if q.asks() && q.approvable() => APPROVE_MESSAGE.to_string(),
                    _ => return None,
                };
                Some(self.send_prompt(card.agent.clone(), text))
            }
            CardKind::Menu(_) => self.pick_menu(id, button?),
            CardKind::Tell(_) => match button? {
                0 => self.send_tell(id),
                1 => {
                    self.drop_tell(id);
                    Some(Vec::new())
                }
                _ => None,
            },
            CardKind::Review(_)
            | CardKind::Step(_)
            | CardKind::ShellChange(_)
            | CardKind::Quiz(_)
            | CardKind::Login(_) => None,
        }
    }
}

fn note(ok: bool, text: &str) -> HookReply {
    HookReply::Note {
        ok,
        text: text.into(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use crossterm::event::{KeyCode, KeyEvent};
    use serde_json::json;

    use super::*;
    use crate::app::tests::{agent, app};
    use crate::flag::FlagKind;
    use crate::ipc::HookRequest;
    use crate::llm::{JobKind, LlmEvent};
    use crate::model::{Checkout, PermissionCard, ReviewCard};
    use crate::queue::tests::card;

    fn ipc(req_id: u64, req: HookRequest, now: Instant) -> Msg {
        Msg::Ipc {
            req_id,
            req,
            checkout: None,
            at: SystemTime::now(),
            now,
        }
    }

    /// What the notices are now, as a new tray with none would be told.
    fn notices(a: &mut App, now: Instant) -> Vec<Notice> {
        let fx = a.update(ipc(90, HookRequest::Notices { have: vec![] }, now));
        a.unwatch_notices(90);
        fx.into_iter()
            .find_map(|e| match e {
                Effect::Reply {
                    req_id: 90,
                    decision: HookReply::Notices { list },
                } => Some(list),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn answer(a: &mut App, n: &Notice, answer: Answer) -> (bool, Vec<Effect>) {
        let id = n.id.clone();
        let mut fx = a.update(ipc(91, HookRequest::Answer { id, answer }, Instant::now()));
        let at = fx
            .iter()
            .position(|e| matches!(e, Effect::Reply { req_id: 91, .. }))
            .expect("an answer to the tray");
        match fx.remove(at) {
            Effect::Reply {
                decision: HookReply::Note { ok, .. },
                ..
            } => (ok, fx),
            other => panic!("not a note: {other:?}"),
        }
    }

    fn ask_permission(a: &mut App) -> u64 {
        a.update(ipc(
            7,
            HookRequest::Permission {
                session_id: "s1".into(),
                cwd: "/w/api".into(),
                tool_name: "Bash".into(),
                tool_input: json!({"command": "cargo publish"}),
                pane: Some("%1".into()),
            },
            Instant::now(),
        ));
        a.queue.current().expect("a card").id
    }

    fn gist(a: &mut App, card: u64, result: Result<String, String>) {
        a.update(Msg::Llm(LlmEvent {
            card,
            kind: JobKind::Gist { session_id: None },
            result,
        }));
    }

    fn with_agent() -> App {
        let mut a = app();
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a
    }

    fn said(a: &mut App, text: &str) {
        a.update(Msg::LastMessage {
            agent: a.agents[0].id.clone(),
            checkout: Checkout("/w/api".into()),
            text: text.into(),
            at: SystemTime::now(),
        });
    }

    #[test]
    fn a_permission_is_notified_with_its_summary_and_allowed_from_there() {
        let mut a = with_agent();
        let id = ask_permission(&mut a);
        let now = Instant::now();
        assert!(notices(&mut a, now).is_empty(), "no summary yet");
        gist(&mut a, id, Ok("Publishes the crate.".into()));
        let list = notices(&mut a, now);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "api · permission");
        assert_eq!(list[0].body, "Publishes the crate.");
        assert_eq!(list[0].buttons, ["Allow", "Deny"]);
        let (ok, fx) = answer(&mut a, &list[0], Answer::Button(0));
        assert!(ok);
        assert_eq!(
            fx,
            [Effect::Reply {
                req_id: 7,
                decision: HookReply::Allow
            }]
        );
        assert!(a.queue.is_empty());
        // The same press again finds nothing to answer.
        let (ok, fx) = answer(&mut a, &list[0], Answer::Button(0));
        assert!(!ok && fx.is_empty());
    }

    #[test]
    fn a_request_with_no_summary_can_only_be_denied() {
        let mut a = with_agent();
        let id = ask_permission(&mut a);
        gist(&mut a, id, Err("timed out".into()));
        let list = notices(&mut a, Instant::now());
        assert_eq!(list[0].buttons, ["Deny"]);
        assert!(list[0].body.starts_with("Bash: cargo publish"));
        let (ok, fx) = answer(&mut a, &list[0], Answer::Button(0));
        assert!(ok);
        assert!(matches!(
            &fx[..],
            [Effect::Reply {
                req_id: 7,
                decision: HookReply::Deny { .. }
            }]
        ));
    }

    #[test]
    fn an_answer_to_a_card_that_says_something_else_now_is_refused() {
        let mut a = app();
        let flag = |summary: &str, pending| Flag {
            kind: FlagKind::HighStakes,
            label: "MAIN BRANCH".into(),
            target: "o/r main".into(),
            about: String::new(),
            summary: summary.into(),
            warning: String::new(),
            pending,
        };
        let held = |f| {
            CardKind::Permission(PermissionCard {
                tool_name: "Bash".into(),
                held: Some(Held::Flagged(f)),
                ..Default::default()
            })
        };
        a.queue.push(card(1, "/w/api", held(flag("", true)), 5));
        let now = Instant::now();
        assert!(notices(&mut a, now).is_empty(), "still being checked");
        a.queue.current_mut().unwrap().kind = held(flag("Pushes one commit.", false));
        let list = notices(&mut a, now);
        assert_eq!(list[0].title, "api · permission · MAIN BRANCH");
        assert!(list[0].body.contains("Pushes one commit."));
        assert_eq!(list[0].buttons, ["Allow", "Deny"]);
        a.queue.current_mut().unwrap().kind = held(flag("Force pushes.", false));
        let (ok, fx) = answer(&mut a, &list[0], Answer::Button(0));
        assert!(!ok && fx.is_empty());
        assert_eq!(a.queue.len(), 1);
    }

    #[test]
    fn a_question_is_approved_or_answered_in_your_own_words() {
        for (given, sent) in [
            (Answer::Button(0), APPROVE_MESSAGE),
            (Answer::Text(" after lunch ".into()), "after lunch"),
        ] {
            let mut a = with_agent();
            said(&mut a, "Draft is ready.\n\nShall I send it?");
            let list = notices(&mut a, Instant::now());
            assert_eq!(list[0].title, "api · question");
            assert_eq!(list[0].buttons, ["Approve"]);
            assert!(list[0].reply);
            let (ok, fx) = answer(&mut a, &list[0], given);
            assert!(ok);
            assert_eq!(
                fx,
                [Effect::Send {
                    agent: a.agents[0].id.clone(),
                    text: sent.into(),
                    card: None,
                }]
            );
            assert!(a.queue.is_empty());
        }
    }

    #[test]
    fn a_menu_of_questions_is_answered_one_notice_at_a_time() {
        let mut a = with_agent();
        let option = |l: &str| json!({"label": l, "description": ""});
        let input = json!({"questions": [
            {"question": "Which first?", "options": [option("Menus"), option("Docs")]},
            {"question": "Which colour?", "options":
                [option("Red"), option("Green"), option("Blue"), option("Grey")]},
        ]});
        a.update(ipc(
            7,
            HookRequest::PreTool {
                session_id: "s1".into(),
                transcript_path: String::new(),
                cwd: "/w/api".into(),
                tool_name: crate::choice::TOOL.into(),
                tool_use_id: "t".into(),
                tool_input: input,
                pane: Some("%1".into()),
            },
            Instant::now(),
        ));
        let first = notices(&mut a, Instant::now());
        assert_eq!(first[0].buttons, ["Menus", "Docs"]);
        assert!(answer(&mut a, &first[0], Answer::Button(1)).0);
        // Too many for buttons: numbered, and answered by number.
        let second = notices(&mut a, Instant::now());
        assert_ne!(second[0].id, first[0].id);
        assert!(second[0].buttons.is_empty());
        assert!(second[0].body.contains("3. Blue"), "{}", second[0].body);
        let (ok, fx) = answer(&mut a, &second[0], Answer::Text("3".into()));
        assert!(ok);
        let [
            Effect::Reply {
                req_id: 7,
                decision: HookReply::Answer { input },
            },
        ] = &fx[..]
        else {
            panic!("{fx:?}");
        };
        assert_eq!(
            input["answers"],
            json!({"Which first?": "Docs", "Which colour?": "Blue"})
        );
    }

    #[test]
    fn options_that_do_not_fit_are_left_out_and_take_no_number() {
        let mut a = with_agent();
        let options: Vec<_> = (0..4)
            .map(|n| json!({"label": format!("{n} {}", "x".repeat(150)), "description": ""}))
            .collect();
        a.update(ipc(
            7,
            HookRequest::PreTool {
                session_id: "s1".into(),
                transcript_path: String::new(),
                cwd: "/w/api".into(),
                tool_name: crate::choice::TOOL.into(),
                tool_use_id: "t".into(),
                tool_input: json!({"questions": [{"question": "Which?", "options": options}]}),
                pane: Some("%1".into()),
            },
            Instant::now(),
        ));
        let list = notices(&mut a, Instant::now());
        assert_eq!(list[0].body, format!("{}\nWhich?", super::TOO_LONG));
        let (ok, fx) = answer(&mut a, &list[0], Answer::Text("4".into()));
        assert!(!ok && fx.is_empty());
        assert!(answer(&mut a, &list[0], Answer::Text("none of them".into())).0);
    }

    #[test]
    fn a_card_waiting_behind_the_one_you_look_at_is_notified_once_you_leave() {
        let mut a = app();
        let t = Instant::now();
        a.update(Msg::Focus(true, t));
        a.queue.push(card(
            1,
            "/w/api",
            CardKind::Review(ReviewCard::default()),
            9,
        ));
        a.queue.push(card(
            2,
            "/w/web",
            CardKind::Review(ReviewCard::default()),
            1,
        ));
        assert!(notices(&mut a, t).is_empty(), "you are at aq");
        a.update(Msg::Focus(false, t));
        let list = notices(&mut a, t);
        assert_eq!(list.len(), 1, "the one on screen was seen: {list:?}");
        assert!(list[0].title.starts_with("web"));
        // Back at aq, it stays until it is on screen there.
        a.update(Msg::Focus(true, t));
        assert_eq!(notices(&mut a, t).len(), 1);
        a.queue.remove(1);
        assert!(notices(&mut a, t).is_empty());
    }

    #[test]
    fn without_focus_reports_a_key_counts_for_a_while() {
        let mut a = with_agent();
        let t = Instant::now();
        a.update(Msg::Key(KeyEvent::from(KeyCode::Char('j')), t));
        said(&mut a, "Shall I send it?");
        assert!(notices(&mut a, t + Duration::from_secs(5)).is_empty());
        assert_eq!(notices(&mut a, t + AFTER_KEY).len(), 1);
    }

    #[test]
    fn a_tray_hears_only_of_changes_and_the_setting_takes_all_away() {
        let mut a = with_agent();
        said(&mut a, "Shall I send it?");
        let t = Instant::now();
        let have = vec![notices(&mut a, t)[0].id.clone()];
        let wait = ipc(8, HookRequest::Notices { have }, t);
        let told = |fx: Vec<Effect>| {
            fx.into_iter()
                .find(|e| matches!(e, Effect::Reply { req_id: 8, .. }))
        };
        assert_eq!(told(a.update(wait)), None, "nothing new");
        assert_eq!(told(a.update(Msg::Tick(t))), None);
        a.config.notifications = false;
        assert_eq!(
            told(a.update(Msg::Tick(t))),
            Some(Effect::Reply {
                req_id: 8,
                decision: HookReply::Notices { list: vec![] }
            })
        );
    }
}
