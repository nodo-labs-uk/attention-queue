//! Question cards: a session ended its turn by asking you something (to
//! approve a draft, to pick between two ways), so its last message is put
//! in front of you with keys to answer it. Pure: no I/O.

use std::time::{Duration, SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::{App, Effect, Overlay, PromptDraft};
use crate::flag::FlagState;
use crate::model::{AgentId, Card, CardKind, Checkout};
use crate::review::APPROVE_MESSAGE;
use crate::ui::input::TextInput;
use crate::visible::{cols, visible_lines};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionCard {
    /// The session's last message, as it wrote it.
    pub text: String,
    /// First row on screen.
    pub scroll: usize,
    /// Whether answering may lead to a flagged action.
    pub flag: FlagState,
    /// What the reply leaves you to decide, answer or do, one at a time.
    pub items: crate::items::Items,
}

/// How a piece of a question's text is drawn. Claude writes Markdown, so
/// its marks are taken out and shown as style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Plain,
    Bold,
    /// Inline code, or a line of a code block.
    Code,
    Heading,
    /// A bullet, a quote bar or a rule: there to give shape.
    Mark,
}

/// One row on screen: pieces of text, each with its kind.
pub type Row = Vec<(Kind, String)>;

impl QuestionCard {
    /// Whether the turn ended by asking you something. If not, the card
    /// only says the session waits for your next move.
    pub fn asks(&self) -> bool {
        asks(&self.text)
    }

    /// Whether a yes answers the card: the turn did not ask anything, or it
    /// asks for a go-ahead or names its own pick in its last lines. "How
    /// long did it take?" does not, and has no approve.
    pub fn approvable(&self) -> bool {
        !self.asks()
            || spoken(&self.text)
                .iter()
                .rev()
                .take(TAIL)
                .any(|l| wants_go_ahead(l))
    }

    /// The line that does the asking: the last one with a question mark
    /// or asking words, else the last one. Without its Markdown marks.
    pub fn ask_line(&self) -> String {
        let said = spoken(&self.text);
        let line = said
            .iter()
            .rev()
            .take(TAIL)
            .find(|l| is_asking(l))
            .or(said.last())
            .cloned()
            .unwrap_or_default();
        let line = visible_lines(&line).join(" ");
        inline(&line, Kind::Plain)
            .into_iter()
            .map(|(_, c)| c)
            .collect()
    }

    /// Whether the message has a Markdown table, which reads best as wide
    /// as the card.
    pub fn has_table(&self) -> bool {
        self.text.lines().any(|l| table_line(l).is_some())
    }

    /// The message as rows of at most `width` characters, its Markdown
    /// read: headings, bold, code, bullets, quotes, rules and tables.
    pub fn rows(&self, width: usize) -> Vec<Row> {
        markdown_rows(&self.text, width)
    }
}

/// `text` as rows of at most `width` columns, its Markdown read.
pub fn markdown_rows(text: &str, width: usize) -> Vec<Row> {
    let width = width.max(8);
    let mut rows = Vec::new();
    let mut in_code = false;
    let mut table: Vec<Vec<String>> = Vec::new();
    for line in visible_lines(text) {
        if !in_code && let Some(cells) = table_line(&line) {
            table.push(cells);
            continue;
        }
        if !table.is_empty() {
            table_rows(&std::mem::take(&mut table), width, &mut rows);
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            // Code keeps its own line breaks; a long line is cut, not
            // flowed.
            let chars: Vec<(Kind, char)> = format!("  {line}")
                .chars()
                .map(|c| (Kind::Code, c))
                .collect();
            rows.extend(chars.chunks(width).map(pieces));
            continue;
        }
        let Some((indent, mark, body, kind)) = shape(&line) else {
            rows.push(vec![(Kind::Mark, "─".repeat(width.min(40)))]);
            continue;
        };
        if body.is_empty() && mark.is_empty() {
            rows.push(Row::new());
            continue;
        }
        // Later rows of a bullet line up under its text.
        let first: Vec<(Kind, char)> = " "
            .repeat(indent)
            .chars()
            .map(|c| (Kind::Plain, c))
            .chain(mark.chars().map(|c| (Kind::Mark, c)))
            .collect();
        let hang = first.len().min(width / 2);
        flow(&first, &inline(body, kind), hang, width, &mut rows);
    }
    if !table.is_empty() {
        table_rows(&table, width, &mut rows);
    }
    rows
}

/// The cells of a Markdown table line, one that starts and ends with `|`.
/// A `|` inside backticks or after a backslash stays in its cell.
pub(crate) fn table_line(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    let inner = line.strip_prefix('|')?.strip_suffix('|')?;
    let mut cells = vec![String::new()];
    let (mut code, mut escaped) = (false, false);
    for c in inner.chars() {
        match c {
            '|' if !code && !escaped => cells.push(String::new()),
            _ => {
                if escaped && c == '|' {
                    cells.last_mut()?.pop();
                }
                code ^= c == '`';
                cells.last_mut()?.push(c);
            }
        }
        escaped = c == '\\';
    }
    Some(cells.iter().map(|c| c.trim().to_string()).collect())
}

/// Whether a table line is the rule under the header, such as `|---|:-:|`.
pub(crate) fn is_table_rule(cells: &[String]) -> bool {
    cells
        .iter()
        .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':')))
}

/// A Markdown table as rows of at most `width`: columns lined up between
/// `│`, the header bold with a rule under it, and a cell too wide for its
/// column wrapped inside it.
fn table_rows(lines: &[Vec<String>], width: usize, rows: &mut Vec<Row>) {
    let header = lines.len() > 1 && is_table_rule(&lines[1]);
    let body: Vec<Vec<Vec<(Kind, char)>>> = lines
        .iter()
        .enumerate()
        .filter(|&(i, l)| !(header && i == 1) && !is_table_rule(l))
        .map(|(i, l)| {
            let kind = if header && i == 0 {
                Kind::Bold
            } else {
                Kind::Plain
            };
            l.iter().map(|c| inline(c, kind)).collect()
        })
        .collect();
    let n = body.iter().map(Vec::len).max().unwrap_or(0);
    if n == 0 {
        return;
    }
    let mut natural = vec![1usize; n];
    for line in &body {
        for (c, cell) in line.iter().enumerate() {
            natural[c] = natural[c].max(width_of(cell));
        }
    }
    // Columns that fit in a fair share keep their width; the others share
    // what is left.
    let room = width.saturating_sub(3 * (n - 1)).max(n);
    let mut widths = natural.clone();
    let mut wide: Vec<usize> = (0..n).collect();
    loop {
        let left = room
            - (0..n)
                .filter(|c| !wide.contains(c))
                .map(|c| widths[c])
                .sum::<usize>()
                .min(room);
        let share = (left / wide.len().max(1)).max(1);
        let (fit, rest): (Vec<usize>, Vec<usize>) =
            wide.iter().partition(|&&c| natural[c] <= share);
        if fit.is_empty() || rest.is_empty() {
            if fit.is_empty() {
                for (k, &c) in rest.iter().enumerate() {
                    widths[c] = share + usize::from(k < left % rest.len().max(1));
                }
            }
            break;
        }
        wide = rest;
    }
    let bar = |row: &mut Vec<(Kind, char)>| row.extend(" │ ".chars().map(|c| (Kind::Mark, c)));
    for (i, line) in body.iter().enumerate() {
        let cells: Vec<Vec<Vec<(Kind, char)>>> = (0..n)
            .map(|c| {
                let mut wrapped = Vec::new();
                let text = line.get(c).cloned().unwrap_or_default();
                flow(&[], &text, 0, widths[c], &mut wrapped);
                wrapped
                    .iter()
                    .map(|r| {
                        r.iter()
                            .flat_map(|(k, t)| t.chars().map(|ch| (*k, ch)))
                            .collect()
                    })
                    .collect()
            })
            .collect();
        let height = cells.iter().map(Vec::len).max().unwrap_or(1);
        for r in 0..height {
            let mut row = Vec::new();
            for c in 0..n {
                if c > 0 {
                    bar(&mut row);
                }
                let part = cells[c].get(r).cloned().unwrap_or_default();
                let pad = widths[c].saturating_sub(width_of(&part));
                row.extend(part);
                if c + 1 < n {
                    row.extend(std::iter::repeat_n((Kind::Plain, ' '), pad));
                }
            }
            while row.last().is_some_and(|&(_, ch)| ch == ' ') {
                row.pop();
            }
            rows.push(pieces(&row));
        }
        if header && i == 0 {
            let rule: Vec<String> = widths.iter().map(|&w| "─".repeat(w)).collect();
            rows.push(vec![(Kind::Mark, rule.join("─┼─"))]);
        }
    }
}

/// A line's Markdown shape: its indent, the mark drawn in front (a bullet
/// or a quote bar), the text after the line's own marks, and how that text
/// is drawn. `None` for a rule.
pub(crate) fn shape(line: &str) -> Option<(usize, &'static str, &str, Kind)> {
    let trimmed = line.trim_start();
    let indent = line.len() - trimmed.len();
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if trimmed.len() >= 3 && trimmed.chars().all(|c| c == '-' || c == '*') {
        None
    } else if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
        Some((indent, "", trimmed[hashes..].trim(), Kind::Heading))
    } else if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        Some((indent, "• ", rest, Kind::Plain))
    } else if let Some(rest) = trimmed.strip_prefix("> ") {
        Some((indent, "│ ", rest, Kind::Plain))
    } else {
        Some((indent, "", trimmed, Kind::Plain))
    }
}

/// One line of a Markdown file as it reads, for the diff view: the same
/// marks as a question card, but not flowed, so each line keeps its place
/// for comments. A fence line shows as written; `in_code` says the line is
/// inside a fenced block.
pub fn markdown_line(line: &str, in_code: bool) -> Row {
    if line.trim_start().starts_with("```") {
        return vec![(Kind::Mark, line.to_string())];
    }
    if in_code {
        return vec![(Kind::Code, line.to_string())];
    }
    let Some((indent, mark, body, kind)) = shape(line) else {
        return vec![(Kind::Mark, "─".repeat(line.trim().chars().count().max(3)))];
    };
    let first: Vec<(Kind, char)> = " "
        .repeat(indent)
        .chars()
        .map(|c| (Kind::Plain, c))
        .chain(mark.chars().map(|c| (Kind::Mark, c)))
        .chain(inline(body, kind))
        .collect();
    pieces(&first)
}

/// `text` with its inline marks read: `**bold**` and `` `code` ``, each
/// only when it is closed on the same line.
pub(crate) fn inline(text: &str, base: Kind) -> Vec<(Kind, char)> {
    let chars: Vec<char> = text.chars().collect();
    let closes = |from: usize, mark: &[char]| chars[from..].windows(mark.len()).any(|w| w == mark);
    let mut out = Vec::new();
    let (mut bold, mut code) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let star = chars[i] == '*' && chars.get(i + 1) == Some(&'*');
        if chars[i] == '`' && (code || closes(i + 1, &['`'])) {
            code = !code;
            i += 1;
        } else if star && !code && (bold || closes(i + 2, &['*', '*'])) {
            bold = !bold;
            i += 2;
        } else {
            let kind = match (code, bold) {
                (true, _) => Kind::Code,
                (false, true) if base == Kind::Plain => Kind::Bold,
                _ => base,
            };
            out.push((kind, chars[i]));
            i += 1;
        }
    }
    out
}

/// How many columns `chars` take.
fn width_of(chars: &[(Kind, char)]) -> usize {
    chars.iter().map(|&(_, c)| cols(c)).sum()
}

/// Lays `first` then `body` out in rows of `width` columns, breaking at
/// spaces where it can; rows after the first start `hang` spaces in.
pub(crate) fn flow(
    first: &[(Kind, char)],
    body: &[(Kind, char)],
    hang: usize,
    width: usize,
    rows: &mut Vec<Row>,
) {
    let mut row: Vec<(Kind, char)> = first.to_vec();
    let mut rest = body;
    loop {
        let room = width.saturating_sub(width_of(&row)).max(1);
        let mut used = 0;
        let fits = rest
            .iter()
            .take_while(|&&(_, c)| {
                used += cols(c);
                used <= room
            })
            .count();
        if fits == rest.len() {
            row.extend_from_slice(rest);
            rows.push(pieces(&row));
            return;
        }
        // The last space that fits, else a cut mid-word.
        let cut = rest[..=fits]
            .iter()
            .rposition(|(_, c)| *c == ' ')
            .filter(|&at| at > 0);
        let (line, next) = match cut {
            Some(at) => (&rest[..at], &rest[at + 1..]),
            None => rest.split_at(fits.max(1)),
        };
        row.extend_from_slice(line);
        rows.push(pieces(&row));
        row = vec![(Kind::Plain, ' '); hang];
        rest = next;
    }
}

/// Characters gathered into runs of one kind.
fn pieces(chars: &[(Kind, char)]) -> Row {
    let mut row: Row = Vec::new();
    for &(kind, c) in chars {
        match row.last_mut() {
            Some((k, text)) if *k == kind => text.push(c),
            _ => row.push((kind, c.to_string())),
        }
    }
    row
}

/// How much later than its turn's end a question card is dated.
const AFTER_ITS_REVIEW: Duration = Duration::from_secs(30);

/// Words that ask for a go-ahead: a yes answers them in full.
const GO_AHEAD: [&str; 9] = [
    "approve",
    "say the word",
    "shall i",
    "should i",
    "want me to",
    "would you like",
    "do you want",
    "confirm",
    "go ahead",
];

/// Words that ask for an answer in your own words.
const OPEN: [&str; 3] = ["let me know", "your call", "which one"];

/// Whether a message ends by asking for an answer: a question mark or
/// asking words in its last few lines. Code blocks are left out, since
/// code is full of question marks.
pub fn asks(text: &str) -> bool {
    spoken(text).iter().rev().take(TAIL).any(|l| is_asking(l))
}

/// How many of a message's last lines are looked at.
const TAIL: usize = 4;

/// The lines of a message that are not blank and not code.
fn spoken(text: &str) -> Vec<String> {
    let mut in_code = false;
    let mut said = Vec::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
        } else if !in_code && !line.trim().is_empty() {
            said.push(line.trim().to_string());
        }
    }
    said
}

fn is_asking(line: &str) -> bool {
    let line = line.to_lowercase();
    line.contains('?') || GO_AHEAD.iter().chain(&OPEN).any(|w| has_words(&line, w))
}

/// Words that name the session's own pick: a yes means "go with it".
const PICK: [&str; 5] = [
    "my pick",
    "i'd pick",
    "i'd go with",
    "i recommend",
    "recommended",
];

/// Whether a yes answers `line`.
fn wants_go_ahead(line: &str) -> bool {
    let line = line.to_lowercase();
    GO_AHEAD.iter().chain(&PICK).any(|w| has_words(&line, w))
}

/// Whether `words` is in `line` as whole words: "confirm" asks, but
/// "I confirmed the fix" reports.
fn has_words(line: &str, words: &str) -> bool {
    line.match_indices(words).any(|(i, _)| {
        let before = line[..i].chars().next_back();
        let after = line[i + words.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

impl App {
    /// A session's last message, read when its turn ended. One that asks
    /// for an answer becomes a card, in place of the session's last one.
    pub(crate) fn on_last_message(
        &mut self,
        agent: AgentId,
        checkout: Checkout,
        text: String,
        at: SystemTime,
    ) -> Vec<Effect> {
        // The session has moved on, or has gone, since it was read.
        let Some(session_id) = self
            .agent(&agent)
            // A login error is the login card's to show.
            .filter(|a| a.waiting && a.login.is_none())
            .map(|a| a.session_id.clone())
        else {
            return Vec::new();
        };
        self.drop_questions(true, |a| *a == agent);
        // A message of yours already waits for this session. It answers the
        // question the moment it is sent, so a card would only flash up.
        let answered =
            self.prompts.contains_key(&agent) || self.held.values().any(|(a, _)| *a == agent);
        // A turn that asks nothing still waits for your next move, unless
        // its project checks nothing or a reviewer has it first.
        let vibe = self.config.mode_for(&checkout) == crate::model::Mode::Vibe;
        let quiet = vibe || self.peer_has(&agent);
        if answered || (quiet && !asks(&text)) {
            return Vec::new();
        }
        self.next_card_id += 1;
        self.queue.push(Card {
            id: self.next_card_id,
            checkout,
            agent,
            // Behind the review or quiz of the same turn, which is made a
            // moment later and says in its heading what was asked:
            // answering there answers this too.
            created: at + AFTER_ITS_REVIEW,
            kind: CardKind::Question(QuestionCard {
                text,
                scroll: 0,
                flag: FlagState::None,
                items: Default::default(),
            }),
        });
        let id = self.next_card_id;
        let mut effects = self.check_question(id, Some(session_id));
        effects.extend(self.list_items(id));
        effects
    }

    /// What `agent` asked at the end of its turn, while that is unanswered.
    pub fn question_of(&self, agent: &AgentId) -> Option<&QuestionCard> {
        self.queue.iter().find_map(|c| match &c.kind {
            CardKind::Question(q) if &c.agent == agent => Some(q),
            _ => None,
        })
    }

    /// Closes the question cards of the sessions `gone` picks: a question
    /// is over once its session is answered or working again. Answered
    /// `elsewhere` (not from aq), the one on screen stays, marked.
    pub(crate) fn drop_questions(&mut self, elsewhere: bool, gone: impl Fn(&AgentId) -> bool) {
        let ids: Vec<u64> = self
            .queue
            .iter()
            .filter(|c| matches!(c.kind, CardKind::Question(_)) && gone(&c.agent))
            .map(|c| c.id)
            .collect();
        // A stashed question is over then too.
        self.stashed.retain(|c| !gone(&c.agent));
        for id in ids {
            if elsewhere {
                self.answered_elsewhere(id);
            } else {
                self.queue.remove(id);
            }
        }
    }

    /// `a` or `y` approves a question that asks for a go-ahead, `d` drops
    /// the card and sends nothing, `1` to `9` send a saved reply, Enter or
    /// `i` writes a reply, `x` stashes the
    /// card, `g` goes to the session's window; the rest scroll.
    pub(crate) fn on_question_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let (id, agent) = (card.id, card.agent.clone());
        let page = self.screen.map_or(10, |(_, h)| (h as usize / 2).max(1));
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(effects) = self.on_items_key(key) {
            return effects;
        }
        match key.code {
            KeyCode::Char('a' | 'y') if !ctrl => {
                if !self
                    .question_of(&agent)
                    .is_some_and(QuestionCard::approvable)
                {
                    self.set_status("This question needs your own words: Enter to reply");
                    return Vec::new();
                }
                if !self.settled(id) {
                    self.too_quick("question");
                    return Vec::new();
                }
                return self.send_prompt(agent, APPROVE_MESSAGE.to_string());
            }
            KeyCode::Char(c @ '1'..='9') => {
                if !self.settled(id) {
                    self.too_quick("question");
                    return Vec::new();
                }
                return self.send_saved(agent, c);
            }
            KeyCode::Char('d') if !ctrl => {
                if !self.settled(id) {
                    self.too_quick("question");
                    return Vec::new();
                }
                // Done for now: the card goes and the session is told nothing.
                self.queue.remove(id);
                self.set_status(format!(
                    "Done for now: window {} waits until you message it",
                    self.window_name(&agent)
                ));
            }
            KeyCode::Enter | KeyCode::Char('i') => {
                let suggestion = self.agent(&agent).and_then(|a| a.suggestion.clone());
                self.overlay = Some(Overlay::Prompt(PromptDraft {
                    agent,
                    input: TextInput::single_line(),
                    group: None,
                    suggestion,
                }));
            }
            KeyCode::Char('x') => {
                if let Some(card) = self.queue.remove(id) {
                    self.stashed.insert(0, card);
                }
                self.set_status("Question stashed: S lists the stashed ones");
            }
            KeyCode::Char('g') if !ctrl => return vec![Effect::GoToWindow { pane: agent.pane }],
            KeyCode::Char('r') if !ctrl => self.open_reader(),
            code => self.scroll_question(code, ctrl, page),
        }
        Vec::new()
    }

    /// `S`: the stashed questions, if there are any.
    pub(crate) fn open_stash(&mut self) {
        if self.stashed.is_empty() {
            self.set_status("Nothing stashed: x on a question stashes it");
        } else {
            self.overlay = Some(Overlay::Stash { cursor: 0 });
        }
    }

    /// In the stash: j/k choose, Enter brings the question back to the
    /// front of the queue, x drops it for good, Esc closes.
    pub(crate) fn on_stash_key(&mut self, key: KeyEvent) {
        let Some(Overlay::Stash { cursor }) = &mut self.overlay else {
            return;
        };
        let n = self.stashed.len();
        // A stashed question goes once its session moves on, even with the
        // stash open.
        if n == 0 {
            self.overlay = None;
            return;
        }
        *cursor = (*cursor).min(n - 1);
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => *cursor = (*cursor + 1).min(n.saturating_sub(1)),
            KeyCode::Char('k') | KeyCode::Up => *cursor = cursor.saturating_sub(1),
            KeyCode::Enter => {
                let card = self.stashed.remove(*cursor);
                let id = card.id;
                self.queue.push(card);
                self.queue.show(id);
                self.overlay = None;
            }
            KeyCode::Char('x') => {
                self.stashed.remove(*cursor);
                *cursor = (*cursor).min(n.saturating_sub(2));
                if self.stashed.is_empty() {
                    self.overlay = None;
                }
            }
            KeyCode::Esc | KeyCode::Char('q' | 'S') => self.overlay = None,
            _ => {}
        }
    }

    /// Scrolls the question, or the message of a tell card.
    pub(crate) fn scroll_question(&mut self, code: KeyCode, ctrl: bool, page: usize) {
        let Some(Card {
            kind: CardKind::Question(qc) | CardKind::Tell(crate::tell::TellCard { message: qc, .. }),
            ..
        }) = self.queue.current_mut()
        else {
            return;
        };
        // The view stops at the last row whatever this says.
        let end = qc.text.len();
        qc.scroll = match code {
            KeyCode::Char('j') | KeyCode::Down => qc.scroll + 1,
            KeyCode::Char('k') | KeyCode::Up => qc.scroll.saturating_sub(1),
            KeyCode::Char('d') if ctrl => qc.scroll + page,
            KeyCode::Char('u') if ctrl => qc.scroll.saturating_sub(page),
            KeyCode::PageDown => qc.scroll + page,
            KeyCode::PageUp => qc.scroll.saturating_sub(page),
            KeyCode::Char('g') | KeyCode::Home => 0,
            KeyCode::Char('G') | KeyCode::End => end,
            _ => qc.scroll,
        }
        .min(end);
    }
}

#[cfg(test)]
mod tests {
    use super::asks;
    use crate::app::tests::{agent, key};
    use crate::app::{App, Effect, Msg, Overlay};
    use crate::config::Config;
    use crate::model::{CardKind, Checkout};
    use crate::theme::builtin_themes;
    use crossterm::event::{KeyCode, KeyEvent};
    use std::time::{Instant, SystemTime};

    fn app() -> App {
        let mut a = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            builtin_themes(),
        );
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a
    }

    fn said(a: &mut App, text: &str) {
        let effects = a.update(Msg::LastMessage {
            agent: a.agents[0].id.clone(),
            checkout: Checkout("/w/api".into()),
            text: text.into(),
            at: SystemTime::now(),
        });
        // A question that mentions an action is checked for a flag, and a
        // long one is sent to Haiku for its items.
        assert!(
            effects.iter().all(|e| matches!(
                e,
                Effect::Llm(job) if matches!(
                    job.kind,
                    crate::llm::JobKind::FlagQuestion { .. } | crate::llm::JobKind::Items { .. }
                )
            )),
            "{effects:?}"
        );
    }

    fn question(a: &App) -> Option<&str> {
        match &a.queue.current()?.kind {
            CardKind::Question(q) => Some(&q.text),
            _ => None,
        }
    }

    #[test]
    fn a_message_asks_when_its_last_lines_do() {
        assert!(asks(
            "Here is the draft.\n\nApprove and I'll push the branch."
        ));
        assert!(asks("Two ways to do it.\n\nWhich do you prefer?"));
        assert!(asks("Done.\n\nSay the word and I'll commit."));
        assert!(!asks("Done: both tests pass."));
        // Asking words inside longer words report, they do not ask.
        assert!(!asks(
            "I confirmed the problem was real before fixing it. If it had been a false alarm, I would have said so."
        ));
        assert!(!asks("Approved changes are merged."));
        assert!(asks("Please confirm and I'll push."));
        // An early question that the message itself went on to settle.
        assert!(!asks(
            "Is it cached? Yes.\n\nSo:\n- a\n- b\n- c\n- d\n\nAll fixed."
        ));
        // Code is not the session talking.
        assert!(!asks("Fixed it:\n\n```rust\nlet x = y?;\n```"));
        assert!(!asks(""));
    }

    #[test]
    fn a_approves_and_the_card_goes() {
        let mut a = app();
        said(&mut a, "Draft below.\n\nApprove and I'll push.");
        assert_eq!(question(&a), Some("Draft below.\n\nApprove and I'll push."));
        let effects = a.update(key('a'));
        assert_eq!(
            effects,
            [Effect::Send {
                agent: a.agents[0].id.clone(),
                text: "Approved, carry on.".into(),
                card: None,
            }]
        );
        assert!(a.queue.is_empty());
    }

    #[test]
    fn a_digit_sends_that_saved_reply() {
        let mut a = app();
        a.config.replies = vec!["Merge it.".into(), "Open a PR.".into()];
        said(&mut a, "Tests pass. What next?");
        assert!(a.update(key('3')).is_empty());
        assert_eq!(
            a.status_text(),
            Some("No saved reply 3: add it to replies in aq's config.toml")
        );
        assert_eq!(
            a.update(key('2')),
            [Effect::Send {
                agent: a.agents[0].id.clone(),
                text: "Open a PR.".into(),
                card: None,
            }]
        );
        assert!(a.queue.is_empty());
    }

    #[test]
    fn bang_in_the_copy_list_types_the_row_in_the_projects_shell() {
        let mut a = app();
        said(&mut a, "Run `cargo test --all` or `git push`.");
        a.update(key('c'));
        a.update(key('k'));
        let effects = a.update(key('!'));
        assert!(
            matches!(&effects[..], [Effect::Shell { command: Some(c), session_id: None, .. }]
                if c == "cargo test --all"),
            "{effects:?}"
        );
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn c_copies_every_link_and_code_and_lists_them_to_choose_from() {
        let mut a = app();
        said(
            &mut a,
            "Open <https://github.com/login/device> and enter `AB12-CD34`.",
        );
        let both = "https://github.com/login/device\nAB12-CD34";
        assert_eq!(a.update(key('c')), [Effect::CopyText(both.into())]);
        assert_eq!(a.status_text(), Some("Copied all 2: Space unticks one"));
        assert!(matches!(&a.overlay, Some(Overlay::Copy(p)) if p.cursor == 1));
        // Space unticks the code, and what is left is copied at once.
        assert_eq!(
            a.update(key(' ')),
            [Effect::CopyText("https://github.com/login/device".into())]
        );
        assert!(a.update(key(' ')).len() == 1, "ticked again");
        a.update(key('a'));
        assert!(a.update(key('j')).is_empty());
        assert_eq!(a.status_text(), Some("Nothing ticked: the last copy stays"));
        assert_eq!(a.update(key('a')), [Effect::CopyText(both.into())]);
        a.update(key('k'));
        assert_eq!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now())),
            [Effect::CopyText("https://github.com/login/device".into())]
        );
        assert_eq!(a.overlay, None);

        let mut one = app();
        said(&mut one, "Run `cargo test`.");
        assert_eq!(
            one.update(key('c')),
            [Effect::CopyText("cargo test".into())]
        );
        assert_eq!(one.overlay, None, "one text needs no list");

        let mut b = app();
        said(&mut b, "All done, nothing to link.");
        assert!(b.update(key('c')).is_empty());
        assert_eq!(
            b.status_text(),
            Some("Nothing to copy on this card: no link and no code")
        );
    }

    #[test]
    fn d_drops_the_card_and_sends_nothing() {
        let mut a = app();
        said(
            &mut a,
            "Run `sudo make install`, then tell me when it's done.",
        );
        assert!(a.update(key('d')).is_empty());
        assert!(a.queue.is_empty());
        assert!(
            a.status_text()
                .is_some_and(|s| s.starts_with("Done for now"))
        );
    }

    #[test]
    fn a_message_already_waiting_answers_the_question_with_no_card() {
        // Its turn is over, but aq has not seen it at its prompt yet.
        let mut a = app();
        a.agents[0].status = crate::agents::AgentStatus::Busy;
        let id = a.agents[0].id.clone();
        let ask = |a: &mut App| {
            a.update(Msg::LastMessage {
                agent: id.clone(),
                checkout: Checkout("/w/api".into()),
                text: "Draft below.\n\nApprove and I'll push.".into(),
                at: SystemTime::now(),
            })
        };
        a.prompts.insert(id.clone(), "next step".into());
        assert!(ask(&mut a).is_empty());
        assert!(a.queue.is_empty(), "the queued message answers it");
        a.prompts.clear();
        a.held.insert(9, (id.clone(), "comments".into()));
        assert!(ask(&mut a).is_empty());
        assert!(a.queue.is_empty(), "so does a card's held message");
        a.held.clear();
        ask(&mut a);
        assert!(question(&a).is_some(), "with nothing waiting it is a card");
    }

    #[test]
    fn an_open_question_cannot_be_approved() {
        let mut a = app();
        said(
            &mut a,
            "How long did the bid take?\n\nOnce you tell me, I'll update today's entries.",
        );
        assert!(a.update(key('a')).is_empty());
        assert_eq!(a.queue.len(), 1, "the card stays");
    }

    #[test]
    fn a_question_with_a_stated_pick_can_be_approved() {
        let pick = |text: &str| super::QuestionCard {
            text: text.into(),
            scroll: 0,
            flag: Default::default(),
            items: Default::default(),
        };
        assert!(
            pick(
                "Is it held or let through?\n\n- **Held (my pick).** A card shows.\n- **Let through.** Nothing shows."
            )
            .approvable()
        );
        assert!(pick("Which one? I'd go with B.").approvable());
        assert!(pick("A or B? I recommend B.").approvable());
        assert!(pick("Which way?\n\n1. Rules (recommended)\n2. Haiku").approvable());
        // A pick alone does not make a message ask.
        assert!(!asks("Went with B, my pick from yesterday."));
    }

    #[test]
    fn the_reply_box_shows_claudes_suggestion() {
        let mut a = app();
        a.agents[0].suggestion = Some("the README".into());
        said(&mut a, "README or API reference?");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        match &a.overlay {
            Some(Overlay::Prompt(d)) => assert_eq!(d.ghost(), Some("the README")),
            other => panic!("no reply box: {other:?}"),
        }
    }

    #[test]
    fn a_paste_on_the_card_goes_into_its_reply_box() {
        let mut a = app();
        said(&mut a, "README or API reference?");
        // With no box open, the paste opens the reply box; nothing is sent.
        assert!(
            a.update(Msg::Paste("the README\nplease".into(), Instant::now()))
                .is_empty()
        );
        // With the box open, it goes on where the cursor is.
        a.update(Msg::Paste(", now".into(), Instant::now()));
        match &a.overlay {
            Some(Overlay::Prompt(d)) => assert_eq!(d.input.text(), "the README please, now"),
            other => panic!("no reply box: {other:?}"),
        }
    }

    #[test]
    fn enter_replies_in_your_own_words() {
        let mut a = app();
        said(&mut a, "README or API reference?");
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert!(matches!(a.overlay, Some(Overlay::Prompt(_))));
        for c in "the README".chars() {
            a.update(key(c));
        }
        let effects = a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert!(matches!(&effects[..], [Effect::Send { text, .. }] if text == "the README"));
        assert!(a.queue.is_empty());
    }

    #[test]
    fn r_reads_the_question_fast_at_a_speed_you_set() {
        use crate::app::Overlay;
        let mut a = app();
        let press =
            |a: &mut App, code: KeyCode| a.update(Msg::Key(KeyEvent::from(code), Instant::now()));
        said(&mut a, "Shall I **merge** the branch now?");
        a.update(key('r'));
        let Some(Overlay::Reader(r)) = &a.overlay else {
            panic!("no reader: {:?}", a.overlay);
        };
        assert_eq!(r.words, ["Shall", "I", "merge", "the", "branch", "now?"]);
        assert!(r.playing());
        assert_eq!(r.wpm, 350);
        let screen = crate::ui::tests::render(&a, 100, 16);
        assert!(
            screen.contains("Reading fast") && screen.contains("Shall"),
            "{screen}"
        );
        assert!(screen.contains("word 1 of 6 · 350 wpm"), "{screen}");
        // Up and Down change the speed, kept in the config.
        let effects = press(&mut a, KeyCode::Up);
        assert!(matches!(effects[..], [Effect::SaveConfig]));
        assert_eq!(a.config.read_wpm, 375);
        // Or type it.
        for c in "600".chars() {
            a.update(key(c));
        }
        let screen = crate::ui::tests::render(&a, 100, 16);
        assert!(screen.contains("New speed: 600"), "{screen}");
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.config.read_wpm, 600);
        // Space pauses; time no longer moves it on.
        a.update(key(' '));
        a.update(Msg::ReadTick(
            Instant::now() + std::time::Duration::from_secs(9),
        ));
        let Some(Overlay::Reader(r)) = &a.overlay else {
            panic!()
        };
        assert!(!r.playing());
        assert_eq!(r.word(), "Shall");
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.overlay, None);
    }

    #[test]
    fn stashed_questions_can_be_brought_back_or_dropped() {
        let mut a = app();
        let enter = || Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now());
        a.update(key('S'));
        assert_eq!(a.overlay, None);
        assert!(a.status_text().unwrap().contains("Nothing stashed"));
        said(&mut a, "Shall I go on?");
        a.update(key('x'));
        assert!(a.queue.is_empty());
        let screen = crate::ui::tests::render(&a, 100, 12);
        assert!(
            screen.lines().next().unwrap().contains("S 1 stashed"),
            "{screen}"
        );
        a.update(key('S'));
        let screen = crate::ui::tests::render(&a, 100, 12);
        assert!(
            screen.contains("Stashed questions") && screen.contains("Shall I go on?"),
            "{screen}"
        );
        // Enter brings it back, first in the queue.
        a.update(enter());
        assert_eq!(a.overlay, None);
        assert!(a.stashed.is_empty());
        assert_eq!(question(&a), Some("Shall I go on?"));
        // x in the list drops it for good.
        a.update(key('x'));
        a.update(key('S'));
        a.update(key('x'));
        assert_eq!(a.overlay, None, "closed once empty");
        assert!(a.stashed.is_empty() && a.queue.is_empty());
        // A stashed question goes once its session is working again.
        said(&mut a, "Tabs or spaces?");
        a.update(key('x'));
        let mut busy = a.agents.clone();
        busy[0].waiting = false;
        a.update(Msg::Agents(busy));
        assert!(a.stashed.is_empty());
    }

    #[test]
    fn a_question_gone_while_the_stash_is_open_is_not_picked() {
        let mut a = app();
        said(&mut a, "Tabs or spaces?");
        a.update(key('x'));
        a.update(key('S'));
        let mut busy = a.agents.clone();
        busy[0].waiting = false;
        a.update(Msg::Agents(busy));
        a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()));
        assert_eq!(a.overlay, None);
        assert!(a.queue.is_empty());
    }

    #[test]
    fn a_finished_turn_waits_for_your_move_except_in_vibe_mode() {
        let mut a = app();
        said(&mut a, "Done. The form keeps its state now.");
        let Some(crate::model::Card {
            kind: CardKind::Question(q),
            ..
        }) = a.queue.current()
        else {
            panic!("a Your move card")
        };
        assert!(!q.asks() && q.approvable());
        assert_eq!(
            crate::ui::kind_label(&a.queue.current().unwrap().kind),
            "your move"
        );
        let effects = a.update(key('a'));
        assert!(
            matches!(&effects[..], [Effect::Send { text, .. }] if text == "Approved, carry on.")
        );
        assert!(a.queue.is_empty());
        a.config
            .set_mode(&Checkout("/w/api".into()), crate::model::Mode::Vibe);
        said(&mut a, "Done again.");
        assert!(a.queue.is_empty(), "vibe mode checks nothing");
        said(&mut a, "Shall I push?");
        assert_eq!(a.queue.len(), 1, "but a question still comes");
    }

    #[test]
    fn a_question_lasts_only_while_its_session_waits_on_it() {
        let mut a = app();
        said(&mut a, "Shall I go on?");
        // A finished turn asks for its last message, whatever the mode.
        let mut busy = a.agents.clone();
        busy[0].waiting = false;
        a.update(Msg::Agents(busy));
        let effects = a.update(Msg::Agents(vec![agent("%1", 1, "api", "/w/api", true)]));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::ReadLastMessage { session_id, .. } if session_id == "s1"
        )));
        said(&mut a, "Shall I go on?");
        // The next turn's question waits behind the one on screen, which
        // was answered in the window and is marked so.
        said(&mut a, "And now: tabs or spaces?");
        assert_eq!(a.queue.len(), 2);
        assert_eq!(question(&a), Some("Shall I go on?"));
        assert!(a.on_stale());
        assert!(a.update(key('a')).is_empty(), "nothing sent");
        assert_eq!(question(&a), Some("And now: tabs or spaces?"));
        // x only stashes it.
        assert!(a.update(key('x')).is_empty());
        assert!(a.queue.is_empty());
        assert_eq!(a.stashed.len(), 1);
        said(&mut a, "Shall I go on?");
        // Answered in its own window: the session is working again.
        let mut busy = a.agents.clone();
        busy[0].waiting = false;
        a.update(Msg::Agents(busy));
        assert!(a.on_stale());
        assert!(a.update(key('a')).is_empty(), "nothing sent");
        assert!(a.queue.is_empty());
        // A message read after the session moved on is not shown.
        said(&mut a, "Shall I go on?");
        assert!(a.queue.is_empty());
    }

    #[test]
    fn a_long_question_scrolls() {
        let mut a = app();
        let text = format!("{}OK?", "line\n".repeat(50));
        said(&mut a, &text);
        a.update(key('j'));
        a.update(key('j'));
        a.update(key('k'));
        let Some(CardKind::Question(q)) = a.queue.current().map(|c| &c.kind) else {
            panic!("no question");
        };
        assert_eq!(q.scroll, 1);
        assert_eq!(q.rows(80).len(), 51);
    }

    #[test]
    fn a_table_lines_up_in_columns_and_wraps_inside_its_cells() {
        let q = super::QuestionCard {
            text: "Two ways:\n\n| | Anki app | Script |\n|---|---|---|\n\
                   | Runs all the time | Yes, an Anki process using 200 MB | No |\n\
                   | Parts | `a|b` | One |\nPick one?"
                .into(),
            scroll: 0,
            flag: Default::default(),
            items: Default::default(),
        };
        assert!(q.has_table());
        // A character two columns wide keeps the lines in place.
        let marks = "| Step | Done |\n|---|---|\n| Build ✅ | yes |\n| Test | no |";
        let bar = |r: &super::Row| {
            let text: String = r.iter().map(|(_, t)| t.as_str()).collect();
            let at = text.find(['│', '┼']).unwrap();
            text[..at].chars().map(crate::visible::cols).sum::<usize>()
        };
        let bars: Vec<usize> = super::markdown_rows(marks, 40).iter().map(bar).collect();
        assert_eq!(bars, [9; 4]);
        let text = |r: &super::Row| r.iter().map(|(_, t)| t.as_str()).collect::<String>();
        let lines: Vec<String> = q.rows(40).iter().map(text).collect();
        assert_eq!(
            lines,
            [
                "Two ways:",
                "",
                "               │ Anki app       │ Script",
                "───────────────┼────────────────┼───────",
                "Runs all the   │ Yes, an Anki   │ No",
                "time           │ process using  │",
                "               │ 200 MB         │",
                "Parts          │ a|b            │ One",
                "Pick one?",
            ]
        );
    }

    #[test]
    fn markdown_is_read_and_not_shown() {
        use super::{Kind, QuestionCard};
        let q = QuestionCard {
            text: "## PR draft\n\n**Title:** Use `Ctrl-O` here\n- one two three four five six\n\
                   ```\nlet x = a ** b;\n```\n2 * 3 and a lone ` stay\n\nApprove **this**?"
                .into(),
            scroll: 0,
            flag: Default::default(),
            items: Default::default(),
        };
        let rows = q.rows(20);
        let text = |r: &super::Row| r.iter().map(|(_, t)| t.as_str()).collect::<String>();
        let lines: Vec<String> = rows.iter().map(text).collect();
        assert_eq!(
            lines,
            [
                "PR draft",
                "",
                "Title: Use Ctrl-O",
                "here",
                "• one two three four",
                "  five six",
                "  let x = a ** b;",
                "2 * 3 and a lone `",
                "stay",
                "",
                "Approve this?",
            ]
        );
        assert_eq!(rows[0], [(Kind::Heading, "PR draft".to_string())]);
        assert_eq!(rows[2][0], (Kind::Bold, "Title:".to_string()));
        assert!(rows[2].contains(&(Kind::Code, "Ctrl-O".to_string())));
        assert_eq!(rows[4][0], (Kind::Mark, "• ".to_string()));
        assert_eq!(rows[6], [(Kind::Code, "  let x = a ** b;".to_string())]);
        // The line on a review card's heading loses its marks too.
        assert_eq!(q.ask_line(), "Approve this?");
    }
}
