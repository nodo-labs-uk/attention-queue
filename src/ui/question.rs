//! The question card: the session's last message, and the keys that
//! answer it.

use ratatui::Frame;
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::window_of;
use crate::app::{App, project_name};
use crate::items::{Item, ItemKind, ItemList, Items};
use crate::model::Card;
use crate::question::{Kind, QuestionCard};
use crate::tell::{TellCard, tell_name};

/// The keys of a tell card, on the card and along the bottom.
pub const TELL_KEYS: [(&str, &str); 8] = [
    ("y", "send"),
    ("e", "edit first"),
    ("n", "drop"),
    ("r", "read fast"),
    ("c", "copy"),
    ("B", "move to back"),
    ("b", "/btw"),
    ("j/k", "scroll"),
];

pub fn render(frame: &mut Frame, area: Rect, app: &App, card: &Card, qc: &QuestionCard) {
    if let Items::Ready(list) = &qc.items
        && !list.full
    {
        return render_items(frame, area, app, card, list);
    }
    let approve = qc.approvable().then_some(("a", "approve"));
    let keys: Vec<(&str, &str)> = approve
        .into_iter()
        .chain([
            ("d", "done"),
            ("Enter", "reply"),
            ("T", "TL;DR"),
            ("x", "stash"),
            ("r", "read fast"),
            ("c", "copy"),
            ("g", "go to window"),
            ("B", "move to back"),
            ("b", "/btw"),
        ])
        .collect();
    let mut keys = keys;
    if matches!(qc.items, Items::Ready(_)) {
        keys.insert(0, ("v", "back to the list"));
    }
    let mut title = if qc.asks() {
        format!("{} is asking", app.agent_kind(&card.agent).name())
    } else {
        "Your move: it finished its turn".to_string()
    };
    if qc.items == Items::Listing {
        title.push_str(" · listing what needs you…");
    }
    render_text(frame, area, app, card, qc, &title, &keys);
}

/// The keys of a card showing its items, for the item on screen.
pub fn item_keys(list: &ItemList) -> Vec<(&'static str, String)> {
    if list.checking() {
        return vec![
            ("Enter", "send".into()),
            ("h", "back".into()),
            ("v", "reply".into()),
            ("d", "done for now".into()),
        ];
    }
    vec![
        ("j/k", "choose".into()),
        ("Enter", "pick".into()),
        ("h/l", "items".into()),
        ("o", "own words".into()),
        ("?", "ask".into()),
        ("v", "reply".into()),
        ("d", "done for now".into()),
    ]
}

/// The questions about an item shown under it, newest last.
const ASKS_SHOWN: usize = 2;

/// The widest an item's text and choices run, so they read as a column.
const ITEM_WIDTH: u16 = 72;

/// A card's items as cards of their own, one at a time: the item and its
/// choices in the middle of the card, with a mark for each item in the
/// heading. After the last, the answers are listed to check before they
/// are sent.
fn render_items(frame: &mut Frame, area: Rect, app: &App, card: &Card, list: &ItemList) {
    use ratatui::layout::{Constraint, Flex, Layout};
    use ratatui::widgets::Wrap;
    let t = app.theme();
    let bold = Style::new().fg(t.fg).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(t.dim);
    let acc = Style::new().fg(t.acc).add_modifier(Modifier::BOLD);
    let n = list.items.len();
    let title = match list.items.get(list.at) {
        Some(item) => format!("{} {} of {n}", item.kind.name(), list.at + 1),
        None => format!("Your {n} answers: Enter sends them"),
    };
    let title_style = match list.items.get(list.at) {
        Some(item) => Style::new()
            .fg(kind_colour(item.kind, t))
            .add_modifier(Modifier::BOLD),
        None => acc,
    };
    // Where you are: a mark for each item in its kind's colour, answered
    // or not.
    let mut marks = vec![Span::styled(format!("{title}   "), title_style)];
    for (i, (item, answer)) in list.items.iter().zip(&list.answers).enumerate() {
        let colour = Style::new().fg(kind_colour(item.kind, t));
        let (mark, style) = match (i == list.at, answer) {
            (true, _) => ("●", colour.add_modifier(Modifier::BOLD)),
            (false, Some(_)) => ("✓", dim),
            (false, None) => ("○", colour),
        };
        marks.push(Span::styled(format!("{mark} "), style));
    }
    let head = vec![
        Line::from(marks),
        Line::from(vec![
            Span::styled(project_name(&card.checkout), bold),
            Span::styled(format!("  window {}", window_of(app, card)), dim),
        ]),
    ];
    let [head_area, body, _, keys] = crate::permission::areas(area);
    frame.render_widget(Paragraph::new(head), head_area);
    let mut lines = Vec::new();
    match list.items.get(list.at) {
        Some(item) => {
            let colour = kind_colour(item.kind, t);
            lines.push(Line::from(vec![
                kind_badge(item.kind, t),
                Span::styled(format!("  {}", kind_hint(item)), Style::new().fg(colour)),
            ]));
            lines.push(Line::raw(""));
            lines.push(Line::styled(item.text.clone(), bold));
            if !item.why.is_empty() {
                lines.push(Line::styled(item.why.clone(), dim));
            }
            // Your questions about it, newest last; older ones give way.
            let asks: Vec<_> = list.asks_here().collect();
            for ask in asks.iter().skip(asks.len().saturating_sub(ASKS_SHOWN)) {
                lines.push(Line::raw(""));
                let who = if ask.deep { "  (session's model)" } else { "" };
                lines.push(Line::from(vec![
                    Span::styled("? ", Style::new().fg(colour).add_modifier(Modifier::BOLD)),
                    Span::styled(ask.question.clone(), Style::new().fg(t.key)),
                    Span::styled(who, dim),
                ]));
                let text = ask.answer.replace(crate::llm::FALLBACK_NOTE, "");
                // Haiku could not tell: one line, not its reasons.
                let unknown = !ask.deep && crate::items::UNKNOWN.starts_with(text.trim());
                match &ask.failed {
                    Some(why) => lines.push(Line::styled(why.clone(), Style::new().fg(t.del))),
                    None if unknown && ask.done => lines.push(Line::styled(
                        "Not in the session or the project. A asks the session's own model",
                        dim,
                    )),
                    None if unknown || text.trim().is_empty() => {
                        lines.push(Line::styled("Asking…", dim))
                    }
                    None => {
                        lines.extend(
                            crate::visible::visible_lines(text.trim())
                                .into_iter()
                                .map(|l| Line::styled(l, Style::new().fg(t.fg))),
                        );
                        if ask.done && !ask.deep {
                            lines.push(Line::styled("A asks the session's own model", dim));
                        }
                    }
                }
            }
            lines.push(Line::raw(""));
            let answered = list.answers[list.at].as_deref();
            let own = "In my own words…".to_string();
            let picked = Style::new()
                .fg(t.bg)
                .bg(colour)
                .add_modifier(Modifier::BOLD);
            for (i, choice) in item.choices().iter().chain([&own]).enumerate() {
                let here = i == list.cursor;
                let mark = if here { "▸" } else { " " };
                let style = if here { picked } else { Style::new().fg(t.fg) };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {mark} "), Style::new().fg(colour)),
                    Span::styled(format!(" {choice} "), style),
                ]));
            }
            if let Some(answer) = answered {
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    Span::styled("Your answer: ", dim),
                    Span::styled(answer.to_string(), Style::new().fg(t.key)),
                ]));
            }
        }
        None => {
            for (i, (item, answer)) in list.items.iter().zip(&list.answers).enumerate() {
                lines.push(Line::from(vec![
                    Span::styled(format!("{}. ", i + 1), bold),
                    kind_badge(item.kind, t),
                    Span::styled(format!(" {}", item.text), bold),
                ]));
                let said = answer.as_deref().unwrap_or("No answer yet.");
                lines.push(Line::styled(format!("   {said}"), Style::new().fg(t.key)));
                lines.push(Line::raw(""));
            }
        }
    }
    // In the middle of the card, as tall as the wrapped text is.
    let width = body.width.saturating_sub(4).min(ITEM_WIDTH);
    // Rows once wrapped: near enough, since wrapping at words can only
    // add a row where a word does not fit.
    let rows: usize = lines
        .iter()
        .map(|l| l.width().div_ceil(width.max(1) as usize).max(1))
        .sum();
    let height = (rows as u16 + 1).min(body.height);
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });
    let [column] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(body);
    let [middle] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(column);
    frame.render_widget(para, middle);
    let mut spans = Vec::new();
    for (k, label) in item_keys(list) {
        spans.extend(super::keys::cap(k, &label, t));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), keys);
}

/// The colour that marks an item's kind everywhere on the card, so a
/// decision, a question and a to do are told apart at a glance.
fn kind_colour(kind: ItemKind, t: &crate::theme::Theme) -> ratatui::style::Color {
    match kind {
        ItemKind::Decision => t.hi,
        ItemKind::Question => t.stakes,
        ItemKind::Action => t.others,
    }
}

/// The kind's name as a filled tag, such as ` TO DO `.
fn kind_badge(kind: ItemKind, t: &crate::theme::Theme) -> Span<'static> {
    Span::styled(
        format!(" {} ", kind.name().to_uppercase()),
        Style::new()
            .fg(t.bg)
            .bg(kind_colour(kind, t))
            .add_modifier(Modifier::BOLD),
    )
}

/// What the item asks of you, in a few words.
fn kind_hint(item: &Item) -> &'static str {
    match item.kind {
        ItemKind::Decision if item.options.is_empty() => "yes or no",
        ItemKind::Decision => "pick one",
        ItemKind::Question => "only you know",
        ItemKind::Action => "do it, then say Done",
    }
}

/// `S`: the stashed questions, one row each: where it came from and its
/// first line.
pub fn render_stash(frame: &mut Frame, area: Rect, app: &App, cursor: usize) {
    use super::workspace::{list_box, row, shown};
    let t = app.theme();
    let picked = Style::new().fg(t.bg).bg(t.acc).add_modifier(Modifier::BOLD);
    let rows = app
        .stashed
        .iter()
        .enumerate()
        .map(|(i, card)| {
            let first = match &card.kind {
                crate::model::CardKind::Question(q) => {
                    q.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("")
                }
                _ => "",
            };
            let text = format!(
                " {} · {}  {} ",
                shown(&project_name(&card.checkout)),
                shown(&window_of(app, card)),
                shown(first.trim())
            );
            row(text, i == cursor, picked, t)
        })
        .collect();
    list_box(
        frame,
        area,
        "Stashed questions",
        rows,
        &[("Enter", "bring back"), ("x", "drop")],
        t,
    );
}

/// `aq tell`: one session's message to another, drawn as a question is.
pub fn render_tell(frame: &mut Frame, area: Rect, app: &App, card: &Card, tc: &TellCard) {
    let to = app
        .agent(&card.agent)
        .map_or_else(|| project_name(&card.checkout), tell_name);
    let title = format!("{} asks {to} to do this", tc.from_name);
    render_text(frame, area, app, card, &tc.message, &title, &TELL_KEYS);
}

fn render_text(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    card: &Card,
    qc: &QuestionCard,
    title: &str,
    keys_shown: &[(&str, &str)],
) {
    let t = app.theme();
    let bold = Style::new().fg(t.fg).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(t.dim);
    let head = vec![
        Line::styled(
            title.to_string(),
            Style::new().fg(t.acc).add_modifier(Modifier::BOLD),
        ),
        Line::from(vec![
            Span::styled(project_name(&card.checkout), bold),
            Span::styled(format!("  window {}", window_of(app, card)), dim),
        ]),
    ];
    // The same layout as a permission card: both are a thing to read and
    // a yes or no.
    let [head_area, body, more, keys] = crate::permission::areas(area);
    frame.render_widget(Paragraph::new(head), head_area);
    // A column that reads in one sweep, in the middle of the card when the
    // text is short, as an item card's is; the band at its top. A table
    // takes the card's whole width.
    let width = if qc.has_table() {
        body.width
    } else {
        body.width.min(ITEM_WIDTH)
    };
    let [column] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(body);
    let body = super::permission::flag_band(frame, column, app, &qc.flag);
    let rows = qc.rows(width as usize);
    let height = (rows.len() as u16).min(body.height);
    let [body] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(body);
    let top = qc
        .scroll
        .min(rows.len().saturating_sub(body.height as usize));
    let shown: Vec<Line> = rows
        .iter()
        .skip(top)
        .take(body.height as usize)
        .map(|row| {
            Line::from(
                row.iter()
                    .map(|(kind, text)| {
                        let style = match kind {
                            Kind::Plain => Style::new().fg(t.fg),
                            Kind::Bold => bold,
                            Kind::Code => Style::new().fg(t.key),
                            Kind::Heading => Style::new().fg(t.acc).add_modifier(Modifier::BOLD),
                            Kind::Mark => dim,
                        };
                        Span::styled(text.clone(), style)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    frame.render_widget(Paragraph::new(shown), body);
    let hidden = rows.len().saturating_sub(top + body.height as usize);
    if hidden > 0 {
        let s = if hidden == 1 { "" } else { "s" };
        frame.render_widget(
            Paragraph::new(format!("▾ {hidden} more line{s} (j to scroll)"))
                .style(Style::new().fg(t.hi).add_modifier(Modifier::BOLD)),
            more,
        );
    }
    let mut spans = Vec::new();
    for &(k, label) in keys_shown {
        spans.extend(super::keys::cap(k, label, t));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), keys);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use crate::choice::{Choice, ChoiceCard, ChoiceQuestion};
    use crate::flag::{Flag, FlagKind, FlagState};
    use crate::model::{CardKind, QuestionCard};
    use crate::queue::tests::card;
    use crate::ui::tests::{app, render};

    fn question(flag: FlagState) -> String {
        let mut a = app();
        a.queue.push(card(
            1,
            "/w/socratui",
            CardKind::Question(QuestionCard {
                text: "PR #5 has changes requested.\n\nShall I fix it, then merge?".into(),
                scroll: 0,
                flag,
                items: Default::default(),
            }),
            10,
        ));
        render(&a, 100, 24)
    }

    #[test]
    fn a_flagged_question_shows_the_band_above_its_text() {
        let flag = Flag {
            kind: FlagKind::SomeoneElse,
            label: "SOMEONE ELSE".into(),
            target: "nodo-labs-uk/socratui PR #5 by Timonsc (outside your org)".into(),
            about: String::new(),
            summary: "fixes and merges PR #5 into main".into(),
            warning: "You requested changes on 2026-11-17; no commits since".into(),
            pending: false,
        };
        let text = question(FlagState::Flagged(flag));
        assert!(text.contains("▌▌ QUESTION"), "{text}");
        insta::assert_snapshot!(text);
    }

    #[test]
    fn a_question_being_checked_keeps_one_row_for_it() {
        let text = question(FlagState::Checking);
        insta::assert_snapshot!(text);
    }

    #[test]
    fn a_menu_being_checked_keeps_one_row_for_it() {
        let mut a = app();
        let options = ["Merge as is", "Fix, then merge", "Wait"]
            .map(|l| Choice {
                label: l.into(),
                description: String::new(),
            })
            .to_vec();
        a.queue.push(card(
            1,
            "/w/socratui",
            CardKind::Choice(ChoiceCard {
                req_id: 7,
                input: serde_json::Value::Null,
                questions: vec![ChoiceQuestion {
                    question: "How should I merge PR #5?".into(),
                    header: "Merge".into(),
                    options,
                    multi: false,
                }],
                answers: Vec::new(),
                cursor: 0,
                ticked: BTreeSet::new(),
                flag: FlagState::Checking,
            }),
            10,
        ));
        insta::assert_snapshot!(render(&a, 100, 24));
        // On a phone-width screen the box fills the width and every key
        // still shows, wrapped onto a second row.
        let narrow = render(&a, 40, 24);
        assert!(narrow.contains("╭ Claude is asking"), "{narrow}");
        assert!(narrow.contains("Fix, then merge"), "{narrow}");
        assert!(narrow.contains("answer in the"), "{narrow}");
    }

    #[test]
    fn claude_codes_own_menu_is_a_box_too() {
        let mut a = app();
        a.queue.push(card(
            1,
            "/w/socratui",
            CardKind::Menu(crate::menu::MenuCard {
                menu: crate::agents::ScreenMenu {
                    question: vec!["Do you want to proceed?".into()],
                    options: vec!["1. Yes".into(), "2. No, keep planning".into()],
                    cursor: 0,
                },
                sel: 0,
                picked: false,
            }),
            10,
        ));
        insta::assert_snapshot!(render(&a, 100, 16));
    }
}
