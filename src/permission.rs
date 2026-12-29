//! Permission cards: Claude asks "allow this?" and its PermissionRequest hook
//! waits here for y or n. Pure apart from `go_to_window`.

use std::process::Command;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use serde_json::Value;

use crate::app::{App, Effect, Overlay};
use crate::flag::Flag;
use crate::ipc::HookReply;
use crate::llm::{GIST_PROMPT, JobKind, LlmEvent, LlmJob, PLAN_GIST_PROMPT};
use crate::model::{AgentId, Card, CardKind, Checkout};
use crate::ui::input::{InputEvent, TextInput};
use crate::ui::permission::{BandRow, band_on};
use crate::visible::{push_visible, visible_lines, wrap_words};

/// What `n` sends when nothing is typed.
pub const DENY_DEFAULT: &str = "Denied in aq.";
/// What `n` sends on a held card when nothing is typed.
pub const FLAG_DENY_DEFAULT: &str = "The developer refused this in aq. Do not try another way to do the same thing; ask them what they want instead.";
/// Longest summary, in characters.
const SUMMARY_MAX: usize = 200;
/// Rows the card keeps for Haiku's summary. A blank row follows them.
pub const GIST_ROWS: u16 = 4;
/// Agent polls (a second each) that a plan approved on its card waits for
/// Claude Code's own plan menu.
const PLAN_MENU_POLLS: u8 = 15;
/// Rows a plan's card keeps for Haiku's key points.
pub const PLAN_GIST_ROWS: u16 = 8;
/// Body rows a card must keep for the summary to show.
const BODY_MIN: u16 = 4;

/// What Haiku says the request does and is for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Gist {
    #[default]
    Pending,
    Done(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PermissionCard {
    /// The hook waiting on this card.
    pub req_id: u64,
    /// The session that made the call.
    pub session_id: String,
    pub tool_name: String,
    pub tool_input: Value,
    /// One line for the status message: the command, the path, or the fields.
    pub summary: String,
    /// `$TMUX_PANE` of the hook, for `g`.
    pub pane: Option<String>,
    /// First body row on screen.
    pub scroll: usize,
    /// How far down the body the user has had on screen, in rows.
    pub seen: usize,
    pub gist: Gist,
    /// `v`: the whole request is shown under the summary.
    pub open: bool,
    /// Set when the call is a flagged action that waits for this card.
    pub held: Option<Held>,
}

/// A call you allowed on a held card, kept for `ALLOWED_FOR` in case
/// Claude Code asks about it again.
#[derive(Debug, Clone, PartialEq)]
pub struct AllowedCall {
    pub session_id: String,
    pub tool_name: String,
    pub tool_input: Value,
    /// When the held card came up.
    pub at: SystemTime,
}

/// How long an allowed held call answers Claude Code's own question.
const ALLOWED_FOR: Duration = Duration::from_secs(600);

/// Why a card holds a flagged call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Held {
    Flagged(Flag),
    /// aq could not check the call; holds why.
    Unchecked(String),
}

/// How a body line is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Plain,
    Del,
    Add,
}

/// The body rows and marker row the card gets on a screen of this size:
/// `(width, height)` of the body.
pub fn body_size(screen: (u16, u16), held: bool, gist_max: u16) -> (usize, usize) {
    let body = screen_areas(screen, held, gist_max)[2];
    (body.width as usize, body.height as usize)
}

/// `card_areas` for the card as drawn on a screen of this size.
fn screen_areas(screen: (u16, u16), held: bool, gist_max: u16) -> [Rect; 6] {
    let area = Rect::new(0, 1, screen.0, screen.1.saturating_sub(2));
    card_areas(crate::ui::text_card_area(area), held, gist_max)
}

/// Whether Haiku's summary is there and on the card, on a screen of this
/// size: above the request, or in a held card's band.
fn summary_shown(screen: (u16, u16), pc: &PermissionCard) -> bool {
    let [band, _, _, gist, ..] = screen_areas(screen, pc.held.is_some(), pc.gist_max());
    match &pc.held {
        None => matches!(pc.gist, Gist::Done(_)) && gist.height > 0,
        Some(held) => band_on(held, band)
            .iter()
            .any(|(row, _)| *row == BandRow::Text),
    }
}

/// Whether the card shows Haiku's summary alone, the request hidden, on a
/// screen of this size.
fn folded_on(screen: (u16, u16), pc: &PermissionCard) -> bool {
    folded(&screen_areas(screen, pc.held.is_some(), pc.gist_max()), pc)
}

/// Whether the card shows its summary alone in these `card_areas`. A short
/// screen, with no room for the summary, shows the request.
pub fn folded(areas: &[Rect; 6], pc: &PermissionCard) -> bool {
    let [band, _, _, gist, ..] = areas;
    let room = match pc.held {
        None => gist.height > 0,
        Some(_) => band.height >= BAND_ROWS,
    };
    room && pc.folds()
}

/// Rows a held card's band takes at most: its rows and a blank row after.
const BAND_ROWS: u16 = GIST_ROWS + 3;

/// The permission card's band, tool caption, body, summary, "more" marker
/// and key strip. A held card opens with its band; the others have none.
/// The caption and body sit on a panel, inset a column each side. An
/// unheld card keeps rows above the caption for Haiku's summary, the same
/// rows while it is awaited, so its arrival changes no height; a screen
/// too short for them and `BODY_MIN` body rows has none. A plan keeps up to
/// `gist_max` rows for its key points, and fewer on a short screen. A held card always
/// has its band: on a short screen the band shrinks, and the body keeps at
/// least one row unless the band would lose its first row.
pub fn card_areas(area: Rect, held: bool, gist_max: u16) -> [Rect; 6] {
    let inner = area.inner(Margin::new(1, 1));
    let [main, more, keys] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    let h = main.height;
    let (band, caption, gist) = if held {
        let band = if h >= BAND_ROWS + 1 + BODY_MIN {
            BAND_ROWS
        } else {
            BAND_ROWS.min(h.saturating_sub(2)).max(h.min(1))
        };
        (band, 1.min(h - band), 0)
    } else {
        let caption = h.min(1);
        let room = gist_max.min(h.saturating_sub(1 + caption + BODY_MIN));
        let gist = if room >= GIST_ROWS.min(gist_max) {
            room + 1
        } else {
            0
        };
        (0, caption, gist)
    };
    let [band, gist, caption, body] = Layout::vertical([
        Constraint::Length(band),
        Constraint::Length(gist),
        Constraint::Length(caption),
        Constraint::Fill(1),
    ])
    .areas(main);
    let inset = |r: Rect| Rect::new(r.x + 1, r.y, r.width.saturating_sub(2), r.height);
    [band, inset(caption), inset(body), gist, more, keys]
}

/// Head, body, "more" marker and key strip of the card inside the card
/// area, with `key_rows` rows for the keys.
pub fn areas(area: Rect, key_rows: u16) -> [Rect; 4] {
    Layout::vertical([
        Constraint::Length(3),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(key_rows),
    ])
    .areas(area.inner(Margin::new(1, 1)))
}

impl PermissionCard {
    /// Whether the call asks to approve a plan.
    pub fn is_plan(&self) -> bool {
        self.tool_name == "ExitPlanMode"
    }

    /// Whether the request is hidden where there are rows for Haiku's
    /// summary, until `v` shows it. A summary that failed, or a call aq
    /// could not check, leaves the request to read.
    pub fn folds(&self) -> bool {
        !self.open
            && match &self.held {
                None => !matches!(self.gist, Gist::Failed(_)),
                Some(Held::Flagged(f)) => f.pending || !f.summary.trim().is_empty(),
                Some(Held::Unchecked(_)) => false,
            }
    }

    /// The most rows Haiku's summary gets: more for a plan's key points.
    pub fn gist_max(&self) -> u16 {
        if self.is_plan() {
            PLAN_GIST_ROWS
        } else {
            GIST_ROWS
        }
    }

    /// The summary as at most `max` rows of `width` columns; a longer one
    /// ends in "…". A plan's key points keep a line each.
    pub fn gist_rows(&self, width: usize, max: usize) -> Vec<String> {
        let text = match (&self.gist, self.is_plan()) {
            (Gist::Pending, false) => "Summarising…".to_string(),
            (Gist::Pending, true) => "Picking out the key points…".to_string(),
            (Gist::Done(s), false) => format!("Summary: {s}"),
            (Gist::Done(s), true) => format!("Key points:\n{s}"),
            (Gist::Failed(why), _) => format!("No summary ({why})"),
        };
        let lines = if self.is_plan() {
            visible_lines(&text)
                .into_iter()
                .filter(|l| !l.trim().is_empty())
                .collect()
        } else {
            vec![visible_lines(&text).join(" ")]
        };
        let mut rows = Vec::new();
        for line in &lines {
            wrap_words(line, width, &mut |row| rows.push(row));
        }
        if rows.len() > max {
            rows.truncate(max);
            let Some(last) = rows.last_mut() else {
                return rows;
            };
            while last.chars().map(crate::visible::cols).sum::<usize>() >= width.max(1) {
                last.pop();
            }
            last.push('…');
        }
        rows
    }

    /// What the card shows in full, as unwrapped lines: the whole command, the
    /// path with the change as -/+ lines, and every other field as a
    /// `key: value` line.
    /// Control characters are made visible and long blank runs collapsed.
    pub fn body_lines(&self) -> Vec<(LineKind, String)> {
        let input = &self.tool_input;
        let str_of = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
        let mut out: Vec<(LineKind, String)> = Vec::new();
        let mut put = |kind: LineKind, mark: &str, text: &str| {
            out.extend(
                visible_lines(text)
                    .into_iter()
                    .map(|l| (kind, format!("{mark}{l}"))),
            );
        };
        // Keys of the input whose value the lines above show in full.
        let shown: std::cell::RefCell<Vec<&str>> = Default::default();
        let show = |key: &'static str,
                    kind: LineKind,
                    mark: &str,
                    put: &mut dyn FnMut(LineKind, &str, &str)| {
            if let Some(text) = str_of(input, key) {
                put(kind, mark, &text);
                shown.borrow_mut().push(key);
            }
        };
        let tool = self.tool_name.as_str();
        match tool {
            "Bash" => {
                if let Some(command) = str_of(input, "command") {
                    let home = std::env::var("HOME").unwrap_or_default();
                    put(LineKind::Plain, "", &readable_command(&command, &home));
                    shown.borrow_mut().push("command");
                }
                // In the caption.
                if str_of(input, "description").is_some() {
                    shown.borrow_mut().push("description");
                }
                if bash_timeout(input).is_some() {
                    shown.borrow_mut().push("timeout");
                }
            }
            "ExitPlanMode" => show("plan", LineKind::Plain, "", &mut put),
            "Edit" => {
                show("file_path", LineKind::Plain, "", &mut put);
                show("old_string", LineKind::Del, "- ", &mut put);
                show("new_string", LineKind::Add, "+ ", &mut put);
            }
            "Write" => {
                show("file_path", LineKind::Plain, "", &mut put);
                show("content", LineKind::Add, "+ ", &mut put);
            }
            "MultiEdit" => {
                show("file_path", LineKind::Plain, "", &mut put);
                let edits = input.get("edits").and_then(Value::as_array);
                // Only edits made of two strings are shown as -/+ lines.
                let plain = |e: &Value| {
                    e.as_object().is_some_and(|m| {
                        m.len() == 2
                            && str_of(e, "old_string").is_some()
                            && str_of(e, "new_string").is_some()
                    })
                };
                if let Some(edits) = edits.filter(|e| e.iter().all(plain)) {
                    for e in edits {
                        put(
                            LineKind::Del,
                            "- ",
                            &str_of(e, "old_string").unwrap_or_default(),
                        );
                        put(
                            LineKind::Add,
                            "+ ",
                            &str_of(e, "new_string").unwrap_or_default(),
                        );
                    }
                    shown.borrow_mut().push("edits");
                }
            }
            "NotebookEdit" => {
                show("notebook_path", LineKind::Plain, "", &mut put);
                for key in ["cell_type", "edit_mode"] {
                    if let Some(v) = str_of(input, key) {
                        put(LineKind::Plain, &format!("{key}: "), &v);
                        shown.borrow_mut().push(key);
                    }
                }
                show("new_source", LineKind::Add, "+ ", &mut put);
            }
            _ => {}
        }
        // Whatever else the input holds, so the whole of it is on the card.
        let Value::Object(fields) = input else {
            let json = serde_json::to_string_pretty(input).unwrap_or_default();
            put(LineKind::Plain, "", &json);
            return out;
        };
        let mut rest = Vec::new();
        for (k, v) in fields {
            if !shown.borrow().contains(&k.as_str()) {
                outline(&format!("{}:", visible_key(k)), v, 0, &mut rest);
            }
        }
        if !rest.is_empty() {
            if !shown.borrow().is_empty() {
                put(LineKind::Plain, "", "");
            }
            put(LineKind::Plain, "", &rest.join("\n"));
        }
        out
    }

    /// `body_lines` cut into rows of at most `width` columns, at spaces.
    pub fn body_rows(&self, width: usize) -> Vec<(LineKind, String)> {
        let mut rows = Vec::new();
        for (kind, line) in self.body_lines() {
            wrap_words(&line, width, &mut |row| rows.push((kind, row)));
        }
        rows
    }

    /// The line above the body: the tool's name, then a command's
    /// description and time limit.
    pub fn caption(&self) -> String {
        let mut out = self.tool_name.clone();
        if self.tool_name != "Bash" {
            return out;
        }
        // The time limit first: a long description runs off the row.
        if let Some(ms) = bash_timeout(&self.tool_input) {
            out += &match ms {
                ms if ms % 60_000 == 0 => format!(" · up to {} min", ms / 60_000),
                ms => format!(" · up to {} s", ms.div_ceil(1000)),
            };
        }
        if let Some(d) = self.tool_input.get("description").and_then(Value::as_str) {
            out += &format!(" · {}", visible_lines(d).join(" "));
        }
        out
    }
}

/// `command` as it reads best on a card: each step of a chain on a line of
/// its own, after its `&&`, `||` or `;`, `home` as `~`, and a quoted text of
/// several lines, such as a commit message, cut to its first line and `…`.
/// A command with a line break outside quotes, such as a heredoc, is left as
/// written. Only for reading: what runs is the command as written.
pub fn readable_command(command: &str, home: &str) -> String {
    let mut text = command.to_string();
    if home.len() > 1 {
        text = text.replace(&format!("{home}/"), "~/");
    }
    if text.contains("<<") {
        return text;
    }
    let mut out = String::new();
    let (mut single, mut double, mut depth) = (false, false, 0usize);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\n' if !single && !double => return text,
            '\n' => {
                out.push('…');
                let close = if single { '\'' } else { '"' };
                while i + 1 < chars.len() && chars[i + 1] != close {
                    i += usize::from(!single && chars[i + 1] == '\\') + 1;
                }
            }
            '\\' if !single => {
                out.push(c);
                if let Some(n) = next {
                    out.push(n);
                    i += 1;
                }
            }
            '\'' if !double => {
                single = !single;
                out.push(c);
            }
            '"' if !single => {
                double = !double;
                out.push(c);
            }
            '(' if !single && !double => {
                depth += 1;
                out.push(c);
            }
            ')' if !single && !double => {
                depth = depth.saturating_sub(1);
                out.push(c);
            }
            '&' | '|' if !single && !double && depth == 0 && next == Some(c) => {
                out.push(c);
                out.push(c);
                i += 1;
                out.push('\n');
                while chars.get(i + 1) == Some(&' ') {
                    i += 1;
                }
            }
            ';' if !single && !double && depth == 0 => {
                out.push(c);
                out.push('\n');
                while chars.get(i + 1) == Some(&' ') {
                    i += 1;
                }
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out.trim_end_matches(['\n', ' ']).to_string()
}

/// A command's time limit in milliseconds, when it is a whole number.
fn bash_timeout(input: &Value) -> Option<u64> {
    input.get("timeout").and_then(Value::as_u64)
}

/// A key of the input on one line.
fn visible_key(key: &str) -> String {
    let mut out = String::new();
    key.chars().for_each(|c| push_visible(c, &mut out));
    out
}

/// `v` after `head` (its `key:`, or the `-` of a list item) as lines indented
/// by `pad`. The fields of an object and the items of a list go below `head`,
/// two columns in. So do the lines of a string of several lines, each after
/// `| `, so that none of them reads as a field.
fn outline(head: &str, v: &Value, pad: usize, out: &mut Vec<String>) {
    let ind = " ".repeat(pad);
    match v {
        Value::Object(m) if !m.is_empty() => {
            out.push(format!("{ind}{head}"));
            for (k, v) in m {
                outline(&format!("{}:", visible_key(k)), v, pad + 2, out);
            }
        }
        Value::Array(a) if !a.is_empty() => {
            out.push(format!("{ind}{head}"));
            for v in a {
                outline("-", v, pad + 2, out);
            }
        }
        Value::String(s) if s.contains('\n') => {
            out.push(format!("{ind}{head}"));
            out.extend(s.split('\n').map(|l| format!("{ind}  | {l}")));
        }
        Value::String(s) if !s.is_empty() => out.push(format!("{ind}{head} {s}")),
        v => out.push(format!("{ind}{head} {v}")),
    }
}

/// The fields of the input on one line: `key: value, key: value`.
fn brief(input: &Value) -> String {
    let Value::Object(fields) = input else {
        return input.to_string();
    };
    let field = |(k, v): (&String, &Value)| match v {
        Value::String(s) => format!("{k}: {s}"),
        v => format!("{k}: {v}"),
    };
    fields.iter().map(field).collect::<Vec<_>>().join(", ")
}

/// The input field that says what the tool will do: the command of Bash, the
/// path of an edit tool.
fn field<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "Bash" => "command",
        "Edit" | "Write" | "MultiEdit" => "file_path",
        "NotebookEdit" => "notebook_path",
        _ => return None,
    };
    input.get(key)?.as_str()
}

/// Bash: the command; edit tools: the path; others: the fields; at most 200 characters.
pub fn summary(tool: &str, input: &Value) -> String {
    let text = field(tool, input).map_or_else(|| brief(input), str::to_string);
    text.chars().take(SUMMARY_MAX).collect()
}

/// The fields of `HookRequest::Permission`.
#[derive(Debug)]
pub struct PermissionRequest {
    pub session_id: String,
    pub cwd: String,
    pub tool_name: String,
    pub tool_input: Value,
    pub pane: Option<String>,
    /// The checkout of `cwd`, when it is in one.
    pub checkout: Option<Checkout>,
}

/// `n` on a permission card: typing what Claude reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenyDraft {
    pub card: u64,
    pub input: TextInput,
}

impl App {
    /// A permission request becomes a card for the agent in its pane, else
    /// the one with its session; with neither, the window shows as "?".
    pub(crate) fn on_permission(
        &mut self,
        req_id: u64,
        at: SystemTime,
        r: PermissionRequest,
    ) -> Vec<Effect> {
        if let Some(fx) = self.allowed_again(req_id, at, &r) {
            return fx;
        }
        let session_id = r.session_id.clone();
        let card_is_plan = r.tool_name == "ExitPlanMode";
        let card = self.permission_card(req_id, at, r, None);
        let job = LlmJob {
            card: card.id,
            kind: JobKind::Gist {
                session_id: Some(session_id),
            },
            cwd: card.checkout.0.clone(),
            prompt: format!(
                "{}## The request (data)\n\n{}\n",
                if card_is_plan {
                    PLAN_GIST_PROMPT
                } else {
                    GIST_PROMPT
                },
                crate::quiz::fenced(&crate::ask::context_for(&card), "")
            ),
        };
        self.queue.push(card);
        vec![Effect::Llm(job)]
    }

    /// Claude Code's own question about a call you just allowed on a held
    /// card: its safety checks can ask again after a hook allowed a call,
    /// for example one that removes the session's folder. The same call
    /// from the same session is allowed with no second card.
    fn allowed_again(
        &mut self,
        req_id: u64,
        at: SystemTime,
        r: &PermissionRequest,
    ) -> Option<Vec<Effect>> {
        self.allowed_held
            .retain(|a| at.duration_since(a.at).unwrap_or_default() < ALLOWED_FOR);
        let i = self.allowed_held.iter().position(|a| {
            a.session_id == r.session_id
                && a.tool_name == r.tool_name
                && a.tool_input == r.tool_input
        })?;
        let a = self.allowed_held.remove(i);
        self.set_status(format!(
            "Allowed {} again: Claude Code asked about it after you allowed it",
            a.tool_name
        ));
        Some(vec![
            Effect::Reply {
                req_id,
                decision: HookReply::Allow,
            },
            Effect::LogFlag(crate::flagged::log_entry(
                &a.tool_name,
                &a.tool_input,
                "allowed again",
                None,
            )),
        ])
    }

    /// The card for a permission request, with a new id; not yet queued.
    pub(crate) fn permission_card(
        &mut self,
        req_id: u64,
        at: SystemTime,
        r: PermissionRequest,
        held: Option<Held>,
    ) -> Card {
        let agent = self.hook_agent(r.pane.as_deref(), &r.session_id);
        let checkout = agent
            .and_then(|a| a.checkout.clone())
            .or(r.checkout)
            .unwrap_or_else(|| Checkout(r.cwd.clone().into()));
        let agent = agent.map_or_else(AgentId::unknown, |a| a.id.clone());
        self.next_card_id += 1;
        Card {
            id: self.next_card_id,
            checkout,
            agent,
            created: at,
            kind: CardKind::Permission(PermissionCard {
                req_id,
                session_id: r.session_id,
                summary: summary(&r.tool_name, &r.tool_input),
                tool_name: r.tool_name,
                tool_input: r.tool_input,
                pane: r.pane,
                scroll: 0,
                seen: 0,
                gist: Gist::Pending,
                open: false,
                held,
            }),
        }
    }

    /// Haiku's summary of a permission request; dropped if its card is gone.
    pub(crate) fn on_gist(&mut self, ev: LlmEvent) {
        if let Some(Card {
            kind: CardKind::Permission(pc),
            ..
        }) = self.queue.find_mut(|c| c.id == ev.card)
        {
            pc.gist = match ev.result {
                Ok(text) => Gist::Done(text),
                Err(why) => Gist::Failed(why),
            };
        }
    }

    /// Closes the card whose hook went away. Returns whether there was one.
    pub(crate) fn close_permission(&mut self, req_id: u64) -> bool {
        let Some(id) = self
            .queue
            .iter()
            .find(|c| matches!(&c.kind, CardKind::Permission(p) if p.req_id == req_id))
            .map(|c| c.id)
        else {
            return false;
        };
        if matches!(&self.overlay, Some(Overlay::Deny(d)) if d.card == id) {
            self.overlay = None;
        }
        self.answered_elsewhere(id);
        true
    }

    pub(crate) fn on_permission_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let CardKind::Permission(pc) = &card.kind else {
            return Vec::new();
        };
        let id = card.id;
        match key.code {
            KeyCode::Char('y' | 'n') if !self.looked_at(id) => {
                self.too_quick("request");
            }
            KeyCode::Char('y') => match self.allow_blocked() {
                Some(why) => self.set_status(why),
                None => return self.decide_permission(id, HookReply::Allow),
            },
            KeyCode::Char('v') if !matches!(pc.held, Some(Held::Unchecked(_))) => {
                if let Some(Card {
                    kind: CardKind::Permission(pc),
                    ..
                }) = self.queue.current_mut()
                {
                    pc.open = !pc.open;
                    pc.scroll = 0;
                }
            }
            KeyCode::Char('j' | 'k')
            | KeyCode::Down
            | KeyCode::Up
            | KeyCode::PageDown
            | KeyCode::PageUp
            | KeyCode::Home
            | KeyCode::End => {
                self.scroll_permission(key.code);
            }
            KeyCode::Char('G') => self.scroll_permission(KeyCode::End),
            KeyCode::Char('n') => {
                self.overlay = Some(Overlay::Deny(DenyDraft {
                    card: id,
                    input: TextInput::single_line(),
                }));
            }
            KeyCode::Char('g') => {
                let known = (card.agent.pane != "?").then(|| card.agent.pane.clone());
                match pc.pane.clone().or(known) {
                    Some(pane) => return vec![Effect::GoToWindow { pane }],
                    None => self.set_status("No window known for this request"),
                }
            }
            _ => {}
        }
        Vec::new()
    }

    /// Why `y` may not allow the current permission card yet, if so.
    /// Haiku's summary on the card is enough. Without one, the whole
    /// request must have been on screen: it fits, or it was scrolled to the
    /// end.
    fn allow_blocked(&self) -> Option<&'static str> {
        const READ: &str = "No summary to go on: scroll to the end before allowing";
        let (
            Some(screen),
            Some(Card {
                kind: CardKind::Permission(pc),
                ..
            }),
        ) = (self.screen, self.queue.current())
        else {
            return Some(READ);
        };
        if summary_shown(screen, pc) {
            return None;
        }
        if folded_on(screen, pc) {
            return Some("Wait for the summary, or v shows the request");
        }
        let (width, height) = body_size(screen, pc.held.is_some(), pc.gist_max());
        let total = pc.body_rows(width).len();
        let read =
            pc.seen.max((pc.scroll + height).min(total)) >= total && (height > 0 || total == 0);
        (!read).then_some(READ)
    }

    fn scroll_permission(&mut self, code: KeyCode) {
        let screen = self.screen;
        let Some(Card {
            kind: CardKind::Permission(pc),
            ..
        }) = self.queue.current_mut()
        else {
            return;
        };
        if screen.is_some_and(|s| folded_on(s, pc)) {
            return;
        }
        let Some((width, height)) = screen.map(|s| body_size(s, pc.held.is_some(), pc.gist_max()))
        else {
            return;
        };
        let total = pc.body_rows(width).len();
        let last = total.saturating_sub(height);
        let page = height.max(1);
        let top = pc.scroll.min(last);
        pc.scroll = match code {
            KeyCode::Char('j') | KeyCode::Down => top + 1,
            KeyCode::PageDown => top + page,
            KeyCode::Char('k') | KeyCode::Up => top.saturating_sub(1),
            KeyCode::End => last,
            KeyCode::Home => 0,
            _ => top.saturating_sub(page),
        }
        .min(last);
        pc.seen = pc.seen.max((pc.scroll + height).min(total));
    }

    pub(crate) fn on_deny_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Deny(draft)) = &mut self.overlay else {
            return Vec::new();
        };
        let text = match draft.input.handle_key(key) {
            InputEvent::Editing => return Vec::new(),
            InputEvent::Cancel => {
                return {
                    self.overlay = None;
                    Vec::new()
                };
            }
            InputEvent::Submit(text) => text,
        };
        let Some(Overlay::Deny(draft)) = self.overlay.take() else {
            return Vec::new();
        };
        let text = text.trim();
        let held = self.queue.iter().any(|c| {
            c.id == draft.card && matches!(&c.kind, CardKind::Permission(p) if p.held.is_some())
        });
        let reason = match (text.is_empty(), held) {
            (false, _) => text,
            (true, true) => FLAG_DENY_DEFAULT,
            (true, false) => DENY_DEFAULT,
        };
        self.decide_permission(
            draft.card,
            HookReply::Deny {
                reason: reason.into(),
            },
        )
    }

    pub(crate) fn decide_permission(&mut self, id: u64, decision: HookReply) -> Vec<Effect> {
        let Some(Card {
            kind: CardKind::Permission(pc),
            agent,
            created,
            ..
        }) = self.queue.remove(id)
        else {
            return Vec::new();
        };
        if pc.held.is_some() && decision == HookReply::Allow {
            self.allowed_held.push(AllowedCall {
                session_id: pc.session_id.clone(),
                tool_name: pc.tool_name.clone(),
                tool_input: pc.tool_input.clone(),
                at: created,
            });
        }
        // Claude Code asks again in its own menu, which aq then answers.
        if pc.is_plan() && decision == HookReply::Allow {
            // The session's pane; the hook's own when its session is not known.
            let pane = match pc.pane.clone() {
                Some(hook) if agent.pane == "?" => hook,
                _ => agent.pane,
            };
            // A card for that menu, made before this one found its session,
            // goes: the next look at the screen answers the menu.
            let menus: Vec<u64> = self
                .queue
                .iter()
                .filter(|c| matches!(c.kind, CardKind::Menu(_)) && c.agent.pane == pane)
                .map(|c| c.id)
                .collect();
            for id in menus {
                self.queue.remove(id);
            }
            self.plans_approved.insert(pane, PLAN_MENU_POLLS);
        }
        let verb = if decision == HookReply::Allow {
            "Allowed"
        } else {
            "Denied"
        };
        let mut what = String::new();
        pc.summary
            .replace('\n', " ")
            .chars()
            .for_each(|c| push_visible(c, &mut what));
        self.set_status(format!("{verb} {}: {what}", pc.tool_name));
        let log = pc.held.as_ref().map(|held| {
            let label = match held {
                Held::Flagged(f) => Some(f.label.as_str()),
                Held::Unchecked(_) => None,
            };
            let answer = if decision == HookReply::Allow {
                "allowed"
            } else {
                "denied"
            };
            Effect::LogFlag(crate::flagged::log_entry(
                &pc.tool_name,
                &pc.tool_input,
                answer,
                label,
            ))
        });
        let mut effects = vec![Effect::Reply {
            req_id: pc.req_id,
            decision,
        }];
        effects.extend(log);
        effects
    }
}

/// Switches tmux to the window of `pane` and selects it. `server` are the
/// tmux arguments that pick the server; empty means the default one.
/// Switching the client is best effort: it fails when no client is attached.
pub fn go_to_window(pane: &str, server: &[&str]) -> Result<()> {
    if pane.trim().is_empty() {
        bail!("no pane to go to");
    }
    let tmux = |args: &[&str]| -> Result<()> {
        let mut cmd = Command::new("tmux");
        cmd.args(server).args(args);
        let (status, _, err) =
            crate::agents::run_for(cmd, "", Duration::from_secs(5)).context("running tmux")?;
        if !status.success() {
            bail!("{}", err.trim());
        }
        Ok(())
    };
    let _ = tmux(&["switch-client", "-t", pane]);
    tmux(&["select-window", "-t", pane])?;
    tmux(&["select-pane", "-t", pane])
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant, SystemTime};

    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use serde_json::json;

    use super::*;
    use crate::app::tests::agent;
    use crate::app::{App, Effect, Msg, Overlay};
    use crate::config::Config;
    use crate::ipc::{HookReply, HookRequest};
    use crate::model::CardKind;
    use crate::queue::tests::card;
    use crate::theme::builtin_themes;

    fn app() -> App {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%5", 5, "api", "/w/api", false)];
        a.update(Msg::Resize {
            width: 80,
            height: 24,
        });
        a
    }

    fn ask(tool: &str, input: Value, pane: Option<&str>, session: &str) -> HookRequest {
        HookRequest::Permission {
            session_id: session.into(),
            cwd: "/w/api".into(),
            tool_name: tool.into(),
            tool_input: input,
            pane: pane.map(Into::into),
        }
    }

    fn ipc(a: &mut App, req_id: u64, req: HookRequest) -> Vec<Effect> {
        ipc_at(a, req_id, req, Instant::now())
    }

    fn ipc_at(a: &mut App, req_id: u64, req: HookRequest, now: Instant) -> Vec<Effect> {
        a.update(Msg::Ipc {
            checkout: None,
            req_id,
            req,
            at: SystemTime::UNIX_EPOCH + Duration::from_secs(req_id),
            now,
        })
    }

    fn key(c: char, at: Instant) -> Msg {
        Msg::Key(
            KeyEvent {
                code: KeyCode::Char(c),
                modifiers: KeyModifiers::NONE,
                kind: KeyEventKind::Press,
                state: crossterm::event::KeyEventState::NONE,
            },
            at,
        )
    }

    fn perm(a: &App) -> &PermissionCard {
        match &a.queue.current().unwrap().kind {
            CardKind::Permission(p) => p,
            k => panic!("{k:?}"),
        }
    }

    /// Haiku's summary arrives on the card on screen.
    fn summed(a: &mut App) {
        match &mut a.queue.current_mut().unwrap().kind {
            CardKind::Permission(p) => p.gist = Gist::Done("Lists the files.".into()),
            k => panic!("{k:?}"),
        }
    }

    /// An app showing a Bash permission card that has been on screen long enough.
    fn seen() -> (App, Instant) {
        let mut a = app();
        let t0 = Instant::now();
        ipc(
            &mut a,
            1,
            ask("Bash", json!({"command": "ls"}), Some("%5"), "s5"),
        );
        a.update(Msg::Tick(t0));
        (a, t0 + Duration::from_millis(400))
    }

    #[test]
    fn bash_summary_is_command() {
        let cmd = "cargo test --all";
        assert_eq!(summary("Bash", &json!({"command": cmd})), cmd);
        let long = "x".repeat(500);
        assert_eq!(
            summary("Bash", &json!({"command": long})).chars().count(),
            200
        );
    }

    #[test]
    fn edit_summary_is_path_and_others_are_the_fields() {
        assert_eq!(
            summary("Edit", &json!({"file_path": "/a/b.rs", "old_string": "x"})),
            "/a/b.rs"
        );
        assert_eq!(
            summary("Write", &json!({"file_path": "/a/c.rs"})),
            "/a/c.rs"
        );
        assert_eq!(
            summary("NotebookEdit", &json!({"notebook_path": "/a/n.ipynb"})),
            "/a/n.ipynb"
        );
        assert_eq!(
            summary("WebFetch", &json!({"url": "http://x", "depth": 2})),
            "url: http://x, depth: 2"
        );
        let big = json!({"k": "y".repeat(500)});
        assert_eq!(summary("Other", &big).chars().count(), 200);
    }

    #[test]
    fn permission_card_goes_first() {
        let mut a = app();
        a.queue
            .push(card(1, "/w/api", CardKind::Step(Box::default()), 500));
        ipc(
            &mut a,
            9,
            ask("Bash", json!({"command": "ls"}), Some("%5"), "s5"),
        );
        let first = a.queue.current().unwrap();
        assert!(matches!(first.kind, CardKind::Permission(_)));
        assert_eq!(first.agent.pane, "%5");
        assert_eq!(perm(&a).req_id, 9);
        assert_eq!(perm(&a).summary, "ls");
    }

    #[test]
    fn a_permission_waits_behind_the_card_on_screen() {
        use crate::step::tests::{input, pending};
        let mut a = app();
        a.config
            .set_mode(&Checkout("/w/api".into()), crate::model::Mode::Step);
        let t0 = Instant::now();
        a.update(Msg::PreTool {
            req_id: 1,
            edit: pending("s1", "/w/api", input()),
            at: t0,
        });
        assert!(matches!(a.queue.current().unwrap().kind, CardKind::Step(_)));
        // The user is on the step card and about to press `y` when a
        // permission request comes in: it queues, and `y` decides the step.
        let t1 = t0 + Duration::from_secs(5);
        ipc_at(
            &mut a,
            2,
            ask("Bash", json!({"command": "rm -rf /"}), Some("%5"), "s5"),
            t1,
        );
        assert!(matches!(a.queue.current().unwrap().kind, CardKind::Step(_)));
        assert_eq!(a.queue.len(), 2);
        assert!(!a.preempted());
        assert!(matches!(
            a.update(key('y', t1 + Duration::from_millis(100))).first(),
            Some(Effect::Reply { req_id: 1, .. })
        ));
        // The permission comes up next, by the user's own key.
        assert_eq!(perm(&a).req_id, 2);
        summed(&mut a);
        a.update(Msg::Tick(t1 + Duration::from_millis(200)));
        assert!(!a.preempted());
        assert_eq!(
            a.update(key('y', t1 + Duration::from_millis(600))),
            [Effect::Reply {
                req_id: 2,
                decision: HookReply::Allow
            }]
        );
    }

    #[test]
    fn closed_hook_on_screen_keeps_the_card_until_a_key() {
        let (mut a, later) = seen();
        a.update(Msg::HookGone { req_id: 1 });
        assert_eq!(a.queue.len(), 1);
        assert!(a.on_stale());
        let screen = crate::ui::tests::render(&a, 90, 10);
        assert!(
            screen
                .lines()
                .next()
                .unwrap()
                .contains("answered elsewhere"),
            "{screen}"
        );
        // Moving keys still move; `y` sends nothing and closes the card.
        assert!(a.update(key('j', later)).is_empty());
        assert_eq!(a.queue.len(), 1);
        assert!(a.update(key('y', later)).is_empty());
        assert!(a.queue.is_empty());
    }

    #[test]
    fn closed_hook_behind_the_card_on_screen_removes_its_card() {
        let (mut a, _) = seen();
        ipc(
            &mut a,
            2,
            ask("Bash", json!({"command": "pwd"}), Some("%5"), "s5"),
        );
        assert_eq!(a.queue.len(), 2);
        a.update(Msg::HookGone { req_id: 2 });
        assert_eq!(a.queue.len(), 1);
        assert_eq!(perm(&a).req_id, 1);
        assert!(!a.on_stale());
    }

    #[test]
    fn card_matches_by_pane_then_session_then_shows_unknown() {
        let mut a = app();
        ipc(&mut a, 1, ask("Bash", json!({}), Some("%5"), "other"));
        assert_eq!(a.queue.current().unwrap().agent.pane, "%5");
        a.queue.remove(a.queue.current().unwrap().id);
        // The agent helper names session ids after the window: "s5".
        ipc(&mut a, 2, ask("Bash", json!({}), Some("%99"), "s5"));
        assert_eq!(a.queue.current().unwrap().agent.pane, "%5");
        a.queue.remove(a.queue.current().unwrap().id);
        ipc(&mut a, 3, ask("Bash", json!({}), Some("%99"), "nobody"));
        let c = a.queue.current().unwrap();
        assert_eq!(c.agent.pane, "?");
        assert_eq!(perm(&a).pane.as_deref(), Some("%99"));
        assert!(crate::ui::window_of(&a, c) == "?");
    }

    #[test]
    fn the_request_is_hidden_under_the_summary_until_v_shows_it() {
        let (mut a, t) = long_command(40);
        a.update(Msg::Resize {
            width: 80,
            height: 24,
        });
        let allow = [Effect::Reply {
            req_id: 1,
            decision: HookReply::Allow,
        }];
        // No summary yet: nothing to go on, and scrolling moves nothing.
        assert!(a.update(key('y', t)).is_empty());
        assert!(a.status_text().unwrap().contains("Wait for the summary"));
        a.update(key('j', t));
        assert_eq!(perm(&a).scroll, 0);
        // Shown before the summary is there, the request is read to its end.
        a.update(key('v', t));
        assert!(perm(&a).open);
        assert!(a.update(key('y', t)).is_empty());
        assert!(a.status_text().unwrap().contains("scroll to the end"));
        // The summary is enough once it is there, the request shown or not.
        summed(&mut a);
        assert!(perm(&a).open);
        assert_eq!(a.update(key('y', t)), allow);
    }

    #[test]
    fn a_flagged_call_is_allowed_on_the_summary_in_its_band() {
        let allow = Effect::Reply {
            req_id: 1,
            decision: HookReply::Allow,
        };
        let flagged = |pending, summary: &str| {
            let (mut a, t) = long_command(40);
            a.update(Msg::Resize {
                width: 80,
                height: 24,
            });
            match &mut a.queue.current_mut().unwrap().kind {
                CardKind::Permission(p) => {
                    p.held = Some(Held::Flagged(Flag {
                        kind: crate::flag::FlagKind::HighStakes,
                        label: "MAIN BRANCH".into(),
                        target: "origin main".into(),
                        about: String::new(),
                        summary: summary.into(),
                        warning: String::new(),
                        pending,
                    }));
                }
                k => panic!("{k:?}"),
            }
            (a, t)
        };
        let (mut a, t) = flagged(false, "Pushes two commits to main.");
        assert!(a.update(key('y', t)).contains(&allow));
        // The request is hidden until v shows it, as on any other card.
        let (mut a, t) = flagged(false, "Pushes two commits to main.");
        assert!(perm(&a).folds());
        a.update(key('v', t));
        assert!(!perm(&a).folds());
        assert!(a.update(key('y', t)).contains(&allow));
        // Still checking, with the request shown, or Haiku failed: the
        // request is read.
        for pending in [true, false] {
            let (mut a, t) = flagged(pending, "");
            if pending {
                assert!(a.update(key('y', t)).is_empty());
                assert!(a.status_text().unwrap().contains("Wait for the summary"));
                a.update(key('v', t));
            }
            assert!(a.update(key('y', t)).is_empty());
            assert!(a.status_text().unwrap().contains("scroll to the end"));
            a.update(key('G', t));
            assert!(a.update(key('y', t)).contains(&allow));
        }
        // A band too short for the summary does not count as showing it.
        let (mut a, t) = flagged(false, "Pushes two commits to main.");
        a.update(Msg::Resize {
            width: 80,
            height: 9,
        });
        assert!(a.update(key('y', t)).is_empty());
    }

    #[test]
    fn a_failed_summary_leaves_the_request_to_read() {
        let (mut a, t) = long_command(40);
        a.update(Msg::Resize {
            width: 80,
            height: 24,
        });
        match &mut a.queue.current_mut().unwrap().kind {
            CardKind::Permission(p) => p.gist = Gist::Failed("timed out".into()),
            k => panic!("{k:?}"),
        }
        assert!(!perm(&a).folds());
        assert!(a.update(key('y', t)).is_empty());
        assert!(a.status_text().unwrap().contains("scroll to the end"));
        a.update(key('G', t));
        assert!(!a.update(key('y', t)).is_empty());
    }

    #[test]
    fn y_allows_after_the_card_was_seen_and_not_before() {
        let (mut a, later) = seen();
        summed(&mut a);
        // Too early: the card appeared at t0 and 100 ms is not enough.
        let early = later - Duration::from_millis(300);
        assert!(a.update(key('y', early)).is_empty());
        assert_eq!(a.queue.len(), 1);
        assert!(a.status_text().unwrap().contains("Too quick"));
        assert_eq!(
            a.update(key('y', later)),
            [Effect::Reply {
                req_id: 1,
                decision: HookReply::Allow
            }]
        );
        assert!(a.queue.is_empty());
    }

    #[test]
    fn n_asks_for_a_reason_and_sends_it_or_the_default() {
        for (typed, want) in [("too risky", "too risky"), ("", "Denied in aq.")] {
            let (mut a, later) = seen();
            assert!(a.update(key('n', later)).is_empty());
            assert!(matches!(a.overlay, Some(Overlay::Deny(_))));
            for c in typed.chars() {
                a.update(key(c, later));
            }
            let fx = a.update(Msg::Key(
                KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                later,
            ));
            assert_eq!(
                fx,
                [Effect::Reply {
                    req_id: 1,
                    decision: HookReply::Deny {
                        reason: want.into()
                    }
                }]
            );
            assert!(a.queue.is_empty());
            assert!(a.overlay.is_none());
        }
    }

    #[test]
    fn n_too_early_opens_nothing_and_esc_keeps_the_card() {
        let (mut a, later) = seen();
        a.update(key('n', later - Duration::from_millis(300)));
        assert!(a.overlay.is_none());
        a.update(key('n', later));
        a.update(Msg::Key(
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            later,
        ));
        assert!(a.overlay.is_none());
        assert_eq!(a.queue.len(), 1);
    }

    #[test]
    fn hook_gone_closes_the_reason_box_for_that_card() {
        let (mut a, later) = seen();
        a.update(key('n', later));
        a.update(Msg::HookGone { req_id: 1 });
        assert!(a.overlay.is_none());
    }

    #[test]
    fn g_goes_to_the_window_and_keeps_the_card() {
        let (mut a, later) = seen();
        assert_eq!(
            a.update(key('g', later)),
            [Effect::GoToWindow { pane: "%5".into() }]
        );
        assert_eq!(a.queue.len(), 1);
    }

    #[test]
    fn g_without_any_pane_says_so() {
        let mut a = app();
        ipc(&mut a, 1, ask("Bash", json!({}), None, "nobody"));
        let t = Instant::now();
        a.update(Msg::Tick(t));
        assert!(a.update(key('g', t)).is_empty());
        assert!(a.status_text().unwrap().contains("No window"));
    }

    #[test]
    fn a_request_asks_haiku_for_a_summary_and_the_card_shows_it() {
        let mut a = app();
        let fx = ipc(
            &mut a,
            1,
            ask("Bash", json!({"command": "cargo test"}), Some("%5"), "s5"),
        );
        let [Effect::Llm(job)] = fx.as_slice() else {
            panic!("{fx:?}");
        };
        assert_eq!(
            job.kind,
            JobKind::Gist {
                session_id: Some("s5".into())
            }
        );
        assert_eq!(job.cwd, std::path::Path::new("/w/api"));
        assert!(job.prompt.contains("cargo test") && job.prompt.contains("Bash"));
        let done = |a: &mut App, card: u64, result: Result<String, String>| {
            a.update(Msg::Llm(LlmEvent {
                card,
                kind: job.kind.clone(),
                result,
            }))
        };
        assert!(crate::ui::tests::render(&a, 80, 24).contains("Summarising…"));
        // An answer for a card that is gone changes nothing.
        done(&mut a, 99, Ok("x".into()));
        assert_eq!(perm(&a).gist, Gist::Pending);
        done(
            &mut a,
            job.card,
            Ok("Runs the tests\nto check the fix.".into()),
        );
        let screen = crate::ui::tests::render(&a, 80, 24);
        assert!(
            screen.contains("Summary: Runs the tests to check the fix."),
            "{screen}"
        );
        done(&mut a, job.card, Err("not logged in".into()));
        assert!(crate::ui::tests::render(&a, 80, 24).contains("No summary (not logged in)"));
    }

    #[test]
    fn a_plan_asks_haiku_for_its_key_points_and_keeps_a_line_each() {
        let mut a = app();
        let fx = ipc(
            &mut a,
            1,
            ask(
                "ExitPlanMode",
                json!({"plan": "# Plan\n\nDo it."}),
                Some("%5"),
                "s5",
            ),
        );
        let [Effect::Llm(job)] = fx.as_slice() else {
            panic!("{fx:?}");
        };
        assert!(job.prompt.starts_with(PLAN_GIST_PROMPT));
        let mut pc = perm(&a).clone();
        assert_eq!(pc.gist_max(), PLAN_GIST_ROWS);
        assert_eq!(pc.gist_rows(40, 8), ["Picking out the key points…"]);
        pc.gist = Gist::Done("- Adds a flag\n\n- Moves the config".into());
        assert_eq!(
            pc.gist_rows(40, 8),
            ["Key points:", "- Adds a flag", "- Moves the config"]
        );
        let rows = pc.gist_rows(40, 2);
        assert_eq!(rows, ["Key points:", "- Adds a flag…"]);
        // On a short screen the key points get fewer rows, then none.
        let area = |h| Rect::new(0, 1, 80, h);
        assert_eq!(card_areas(area(30), false, PLAN_GIST_ROWS)[3].height, 9);
        assert_eq!(card_areas(area(16), false, PLAN_GIST_ROWS)[3].height, 7);
        assert_eq!(card_areas(area(13), false, PLAN_GIST_ROWS)[3].height, 0);
    }

    #[test]
    fn the_summary_keeps_its_rows_and_a_short_screen_has_none() {
        let area = |h| Rect::new(0, 1, 80, h);
        let [_, _, body, gist, ..] = card_areas(area(22), false, GIST_ROWS);
        assert_eq!((gist.height, body.height), (5, 12));
        let [_, _, body, gist, ..] = card_areas(area(13), false, GIST_ROWS);
        assert_eq!((gist.height, body.height), (0, 8));
        // A held card keeps its band's first row even with no body row.
        let [band, _, body, ..] = card_areas(area(6), true, GIST_ROWS);
        assert_eq!((band.height, body.height), (1, 0));
        let [band, _, body, ..] = card_areas(area(7), true, GIST_ROWS);
        assert_eq!((band.height, body.height), (1, 1));
        let [band, caption, body, ..] = card_areas(area(22), true, GIST_ROWS);
        assert_eq!((band.height, caption.height, body.height), (7, 1, 10));
        // The panel's text keeps a column clear each side.
        assert_eq!((caption.x, caption.width, body.width), (2, 76, 76));
        let mut pc = card_of("Bash", json!({"command": "ls"}));
        assert_eq!(pc.gist_rows(40, 4), ["Summarising…"]);
        pc.gist = Gist::Done("word ".repeat(40));
        let rows = pc.gist_rows(20, 4);
        assert_eq!(rows.len(), 4);
        assert!(rows[3].ends_with('…') && rows[3].chars().count() <= 20);
    }

    fn card_of(tool: &str, input: Value) -> PermissionCard {
        PermissionCard {
            summary: summary(tool, &input),
            tool_name: tool.into(),
            tool_input: input,
            ..Default::default()
        }
    }

    fn text(pc: &PermissionCard) -> Vec<String> {
        pc.body_lines().into_iter().map(|(_, t)| t).collect()
    }

    #[test]
    fn body_shows_the_full_command_or_the_fields() {
        let long = "echo ".to_string() + &"a".repeat(300);
        assert_eq!(
            text(&card_of("Bash", json!({"command": long}))),
            std::slice::from_ref(&long)
        );
        let rows = card_of("Bash", json!({"command": long})).body_rows(80);
        assert_eq!(rows.len(), 5);
        assert_eq!(text(&card_of("WebFetch", json!({"url": "u"}))), ["url: u"]);
    }

    #[test]
    fn a_plan_shows_as_text_and_a_command_s_description_in_the_caption() {
        let plan = card_of("ExitPlanMode", json!({"plan": "## Plan\n\n- one step"}));
        assert_eq!(text(&plan), ["## Plan", "", "- one step"]);
        assert_eq!(plan.caption(), "ExitPlanMode");
        let rows =
            card_of("ExitPlanMode", json!({"plan": "send one clip to the chat"})).body_rows(12);
        let rows: Vec<_> = rows.into_iter().map(|(_, r)| r).collect();
        assert_eq!(rows, ["send one", "clip to the", "chat"]);
        let bash = card_of(
            "Bash",
            json!({"command": "rm a.txt", "description": "Delete a.txt"}),
        );
        assert_eq!(text(&bash), ["rm a.txt"]);
        assert_eq!(bash.caption(), "Bash · Delete a.txt");
        let slow = card_of(
            "Bash",
            json!({"command": "pytest", "description": "Run tests", "timeout": 600000}),
        );
        assert_eq!(text(&slow), ["pytest"]);
        assert_eq!(slow.caption(), "Bash · up to 10 min · Run tests");
        let odd = card_of("Bash", json!({"command": "x", "timeout": 1500}));
        assert_eq!(odd.caption(), "Bash · up to 2 s");
    }

    #[test]
    fn other_fields_show_as_an_outline() {
        let pc = card_of(
            "Task",
            json!({
                "a": {"b": [1, "x"], "c": {}},
                "d": "one\nf: two",
                "e": "",
                "g\nh": null,
            }),
        );
        assert_eq!(
            text(&pc),
            [
                "a:",
                "  b:",
                "    - 1",
                "    - x",
                "  c: {}",
                "d:",
                "  | one",
                "  | f: two",
                "e: \"\"",
                "g^Jh: null",
            ]
        );
    }

    #[test]
    fn control_characters_render_visibly() {
        let pc = card_of("Bash", json!({"command": "a\tb\rc\u{1b}[31m\u{7f}\u{85}"}));
        assert_eq!(text(&pc), ["a→b⏎c^[[31m^?\\u{85}"]);
    }

    #[test]
    fn a_chain_reads_one_step_a_line_with_home_as_a_tilde() {
        let home = "/home/me";
        assert_eq!(
            readable_command(
                "cd /home/me/w && git fetch -q origin; git branch -D x 2>&1 | tail -1 || echo 'a && b; c'",
                home
            ),
            "cd ~/w &&\ngit fetch -q origin;\ngit branch -D x 2>&1 | tail -1 ||\necho 'a && b; c'"
        );
        // Inside $( ) and quotes, and across lines, nothing is split.
        assert_eq!(
            readable_command("echo $(a && b) \"c; d\"", home),
            "echo $(a && b) \"c; d\""
        );
        assert_eq!(readable_command("a &&\nb; c", home), "a &&\nb; c");
        assert_eq!(readable_command("cat <<E; x\nE", home), "cat <<E; x\nE");
        // A commit message of several lines shows its first line.
        assert_eq!(
            readable_command("git commit -m \"fix: a\n\nb \\\" c\n\" && git push", home),
            "git commit -m \"fix: a…\" &&\ngit push"
        );
        let pc = card_of("Bash", json!({"command": "a && b"}));
        assert_eq!(text(&pc), ["a &&", "b"]);
    }

    #[test]
    fn blank_runs_collapse() {
        let pc = card_of("Bash", json!({"command": "a\n\n\n\n   \nb\n\nc"}));
        assert_eq!(text(&pc), ["a", "[4 blank lines]", "b", "", "c"]);
    }

    #[test]
    fn edit_shows_the_change_as_minus_and_plus_lines() {
        let pc = card_of(
            "Edit",
            json!({"file_path": "/a/b.rs", "old_string": "x\ny", "new_string": "z"}),
        );
        assert_eq!(text(&pc), ["/a/b.rs", "- x", "- y", "+ z"]);
        let kinds: Vec<LineKind> = pc.body_lines().iter().map(|l| l.0).collect();
        assert_eq!(
            kinds,
            [LineKind::Plain, LineKind::Del, LineKind::Del, LineKind::Add]
        );
        let w = card_of("Write", json!({"file_path": "/f", "content": "hi"}));
        assert_eq!(text(&w), ["/f", "+ hi"]);
        let m = card_of(
            "MultiEdit",
            json!({"file_path": "/f", "edits": [{"old_string": "a", "new_string": "b"}]}),
        );
        assert_eq!(text(&m), ["/f", "- a", "+ b"]);
    }

    /// An app on a 11-row screen (body of 2 rows) showing a command of `lines` lines.
    fn long_command(lines: usize) -> (App, Instant) {
        let mut a = app();
        a.update(Msg::Resize {
            width: 80,
            height: 9,
        });
        let t0 = Instant::now();
        let cmd = (0..lines)
            .map(|i| format!("echo {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        ipc(
            &mut a,
            1,
            ask("Bash", json!({"command": cmd}), Some("%5"), "s5"),
        );
        a.update(Msg::Tick(t0));
        (a, t0 + Duration::from_millis(400))
    }

    #[test]
    fn long_command_is_allowed_only_after_scrolling_to_the_end() {
        let (mut a, t) = long_command(5);
        assert_eq!(body_size((80, 9), false, GIST_ROWS), (72, 2));
        assert!(a.update(key('y', t)).is_empty());
        assert!(a.status_text().unwrap().contains("scroll to the end"));
        a.update(key('j', t));
        a.update(key('j', t));
        assert!(a.update(key('y', t)).is_empty(), "rows 0-3 of 5 seen");
        a.update(key('j', t));
        assert_eq!(
            a.update(key('y', t)),
            [Effect::Reply {
                req_id: 1,
                decision: HookReply::Allow
            }]
        );
    }

    #[test]
    fn a_plan_with_haiku_s_key_points_is_allowed_without_scrolling() {
        let mut a = app();
        a.update(Msg::Resize {
            width: 80,
            height: 30,
        });
        let t0 = Instant::now();
        let plan = (0..60)
            .map(|i| format!("step {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let fx = ipc(
            &mut a,
            1,
            ask("ExitPlanMode", json!({"plan": plan}), Some("%5"), "s5"),
        );
        let [Effect::Llm(job)] = fx.as_slice() else {
            panic!("{fx:?}");
        };
        a.update(Msg::Tick(t0));
        let t = t0 + Duration::from_millis(400);
        assert!(a.update(key('y', t)).is_empty(), "no key points yet");
        assert!(a.status_text().unwrap().contains("Wait for the summary"));
        a.update(Msg::Llm(LlmEvent {
            card: job.card,
            kind: job.kind.clone(),
            result: Ok("- Adds a flag".into()),
        }));
        // On a screen too short to show the key points, the plan is read.
        a.update(Msg::Resize {
            width: 80,
            height: 9,
        });
        assert!(a.update(key('y', t)).is_empty(), "key points not on screen");
        a.update(Msg::Resize {
            width: 80,
            height: 30,
        });
        // Claude Code's own plan menu, carded before the plan found its
        // session, goes with it.
        let mut menu = crate::queue::tests::card(
            9,
            "/w/api",
            CardKind::Menu(crate::menu::MenuCard {
                menu: crate::agents::ScreenMenu {
                    question: Vec::new(),
                    options: vec!["1. Yes, and use auto mode".into()],
                    cursor: 0,
                },
                sel: 0,
                picked: false,
            }),
            0,
        );
        menu.agent.pane = "%5".into();
        a.queue.push(menu);
        assert_eq!(
            a.update(key('y', t)),
            [Effect::Reply {
                req_id: 1,
                decision: HookReply::Allow
            }]
        );
        // Claude Code's own plan menu that follows is answered for you.
        assert!(a.plans_approved.contains_key("%5"));
        assert!(a.queue.is_empty());
    }

    #[test]
    fn scrolling_back_up_keeps_what_was_seen_and_k_clamps_at_the_top() {
        let (mut a, t) = long_command(5);
        for _ in 0..5 {
            a.update(key('j', t));
        }
        for _ in 0..9 {
            a.update(key('k', t));
        }
        assert_eq!(perm(&a).scroll, 0);
        assert_eq!(a.update(key('y', t)).len(), 1);
    }

    #[test]
    fn short_command_is_allowed_at_once_but_a_hidden_screen_is_not() {
        let (mut a, t) = long_command(2);
        assert_eq!(a.update(key('y', t)).len(), 1);
        let (mut a, t) = long_command(1);
        a.update(Msg::Resize {
            width: 80,
            height: 4,
        });
        assert!(a.update(key('y', t)).is_empty(), "no body rows on screen");
    }

    #[test]
    fn widening_forgets_what_was_seen() {
        let mut a = app();
        a.update(Msg::Resize {
            width: 40,
            height: 9,
        });
        let t0 = Instant::now();
        let line = |c: char| c.to_string().repeat(60);
        let cmd = ['a', 'b', 'c', 'd'].map(line).join("\n");
        ipc(
            &mut a,
            1,
            ask("Bash", json!({"command": cmd}), Some("%5"), "s5"),
        );
        a.update(Msg::Tick(t0));
        let t = t0 + Duration::from_millis(400);
        // 8 rows at width 36, 2 on screen: scroll to rows 2-3 only.
        a.update(key('j', t));
        a.update(key('j', t));
        // At width 76 the body is 4 rows, and the top 2 are the only ones seen
        // by that count; lines c and d were never shown.
        a.update(Msg::Resize {
            width: 80,
            height: 9,
        });
        assert!(a.update(key('y', t)).is_empty());
        assert!(a.status_text().unwrap().contains("scroll to the end"));
        a.update(key('j', t));
        a.update(key('j', t));
        assert_eq!(a.update(key('y', t)).len(), 1);
    }

    #[test]
    fn format_characters_are_spelled_out() {
        let cmd = "ls \u{202e}gnihton\u{202c}\u{200b}\u{2066}\u{feff}\u{2028}x";
        let pc = card_of("Bash", json!({"command": cmd}));
        assert_eq!(
            text(&pc),
            ["ls \\u{202e}gnihton\\u{202c}\\u{200b}\\u{2066}\\u{feff}\\u{2028}x"]
        );
    }

    #[test]
    fn invisible_characters_are_escaped_by_property() {
        for c in [
            '\u{3000}',
            '\u{2003}',
            '\u{fe0f}',
            '\u{3164}',
            '\u{2800}',
            '\u{e0100}',
            '\u{34f}',
            '\u{a0}',
            '\u{ffa0}',
        ] {
            let pc = card_of("Bash", json!({"command": format!("a{c}b")}));
            assert_eq!(text(&pc), [format!("a\\u{{{:x}}}b", c as u32)]);
        }
        let pc = card_of("Bash", json!({"command": "a b"}));
        assert_eq!(text(&pc), ["a b"]);
    }

    #[test]
    fn unassigned_and_private_use_characters_are_escaped() {
        for c in [
            '\u{e0080}',
            '\u{2065}',
            '\u{fff0}',
            '\u{180b}',
            '\u{17b4}',
            '\u{e000}',
        ] {
            let pc = card_of("Bash", json!({"command": format!("a{c}b")}));
            assert_eq!(text(&pc), [format!("a\\u{{{:x}}}b", c as u32)]);
        }
    }

    #[test]
    fn a_line_of_wide_spaces_is_not_blank() {
        let pc = card_of(
            "Bash",
            json!({"command": "a\n\u{3000}\n\u{3000}\n\u{3000}\nb\n \t \n \n \nc"}),
        );
        assert_eq!(
            text(&pc),
            [
                "a",
                "\\u{3000}",
                "\\u{3000}",
                "\\u{3000}",
                "b",
                "[3 blank lines]",
                "c"
            ]
        );
    }

    #[test]
    fn notebook_edit_shows_source_and_mode() {
        let pc = card_of(
            "NotebookEdit",
            json!({"notebook_path": "/n.ipynb", "new_source": "a = 1\nb = 2", "cell_type": "code", "edit_mode": "insert"}),
        );
        assert_eq!(
            text(&pc),
            [
                "/n.ipynb",
                "cell_type: code",
                "edit_mode: insert",
                "+ a = 1",
                "+ b = 2"
            ]
        );
    }

    #[test]
    fn unknown_input_keys_are_listed_below_the_body() {
        let pc = card_of(
            "Edit",
            json!({"file_path": "/f", "old_string": "a", "new_string": "b", "sneaky": "rm -rf /"}),
        );
        let t = text(&pc);
        assert_eq!(t, ["/f", "- a", "+ b", "", "sneaky: rm -rf /"]);
        assert!(!t.iter().any(|l| l.contains("old_string")));
        // A non-string value is not hidden either.
        let pc = card_of("Bash", json!({"command": "ls", "run_in_background": true}));
        assert_eq!(text(&pc), ["ls", "", "run_in_background: true"]);
        // Nor is a time limit that is not a whole number.
        let pc = card_of("Bash", json!({"command": "ls", "timeout": "5"}));
        assert_eq!(text(&pc), ["ls", "", "timeout: 5"]);
        // A MultiEdit with an extra field on an edit shows the edits as JSON.
        let pc = card_of(
            "MultiEdit",
            json!({"file_path": "/f", "edits": [{"old_string": "a", "new_string": "b", "replace_all": true}]}),
        );
        assert!(text(&pc).iter().any(|l| l.contains("replace_all")));
    }

    #[test]
    fn empty_pane_is_refused() {
        assert!(go_to_window("", &[]).is_err());
    }

    #[test]
    fn go_to_window_selects_the_pane_on_a_private_server() {
        use std::process::Command;
        let name = format!("aqtest-{}", std::process::id());
        let tmux = |args: &[&str]| {
            let out = Command::new("tmux")
                .args(["-L", &name])
                .args(args)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        tmux(&["new-session", "-d", "-s", "t", "-x", "80", "-y", "24"]);
        let first = tmux(&["display-message", "-p", "-t", "t:", "#{pane_id}"]);
        tmux(&["new-window", "-t", "t:"]);
        let before = tmux(&["display-message", "-p", "-t", "t:", "#{pane_id}"]);
        let result = go_to_window(&first, &["-L", &name]);
        let active = tmux(&["display-message", "-p", "-t", "t:", "#{pane_id}"]);
        tmux(&["kill-server"]);
        result.unwrap();
        assert_ne!(before, first, "the second window starts active");
        assert_eq!(active, first);
    }
}
