use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::input;
use super::window::{self, Height};
use crate::ask::{AskState, LineKind, SUMMARISE};
use crate::theme::Theme;

/// Rows of the box a question is typed in, its rule included.
const INPUT_ROWS: u16 = 2;

/// The questions and answers in a panel over the card, with the question
/// being typed in a box along its bottom edge.
pub fn render(frame: &mut Frame, area: Rect, ask: &AskState, t: &Theme) {
    let tldr = !ask.entries.is_empty() && ask.entries.iter().all(|e| e.question == SUMMARISE);
    let code = !ask.entries.is_empty() && ask.entries.iter().all(|e| e.code.is_some());
    let title = match (tldr, code) {
        (true, _) => "TL;DR",
        (_, true) => "What this code does",
        _ => "Ask this session",
    };
    let keys: &[(&str, &str)] = if ask.input.is_some() {
        &[("Enter", "ask")]
    } else {
        &[("b", "/btw")]
    };
    // A short window while the text fits in one with room for the box, so
    // it stays the same size as a question is typed and sent.
    let short = window::place(area, Height::Short);
    let text_rows = usize::from(short.height.saturating_sub(window::INSET.1 + INPUT_ROWS));
    let fits = ask
        .lines(usize::from(short.width.saturating_sub(window::INSET.0)))
        .0
        .len()
        <= text_rows;
    let panel = if fits {
        short
    } else {
        window::place(area, Height::Tall)
    };
    let inner = window::draw(frame, panel, title, keys, t);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    // The question being typed takes the bottom rows, under a rule.
    let input_rows = if ask.input.is_some() {
        INPUT_ROWS.min(inner.height)
    } else {
        0
    };
    let text = Rect {
        height: inner.height - input_rows,
        ..inner
    };
    let (rows, _) = ask.lines(usize::from(text.width));
    let h = usize::from(text.height);
    let scroll = ask.scroll.min(rows.len().saturating_sub(h));
    let lines: Vec<Line> = rows
        .into_iter()
        .skip(scroll)
        .take(h)
        .map(|(kind, text)| match kind {
            LineKind::Question => {
                Line::styled(text, Style::new().fg(t.acc).add_modifier(Modifier::BOLD))
            }
            LineKind::Answer => with_code(&text, Style::new().fg(t.fg), t),
            LineKind::Pending => Line::styled(text, Style::new().fg(t.dim)),
            LineKind::Error => Line::styled(text, Style::new().fg(t.hi)),
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), text);
    if let Some(i) = &ask.input {
        let rule = Rect::new(inner.x, text.bottom(), inner.width, 1);
        frame.render_widget(
            Paragraph::new(Line::styled(
                "─".repeat(usize::from(inner.width)),
                Style::new().fg(t.dim),
            )),
            rule,
        );
        let typed = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
        input::draw_text(frame, typed, i, None, t);
    }
}

/// `text` in `style`, with each `code` span between backticks in the key
/// colour and its backticks dropped. A row with an odd backtick is shown as is.
fn with_code(text: &str, style: Style, t: &Theme) -> Line<'static> {
    let parts: Vec<&str> = text.split('`').collect();
    if parts.len().is_multiple_of(2) {
        return Line::styled(text.to_string(), style);
    }
    Line::from(
        parts
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.is_empty())
            .map(|(i, p)| {
                let s = if i % 2 == 1 {
                    Style::new().fg(t.key)
                } else {
                    style
                };
                Span::styled(p.to_string(), s)
            })
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use crate::app::{Msg, Overlay};
    use crate::ask::{Answer, Entry};
    use crate::model::{CardKind, ReviewCard};
    use crate::queue::tests::card;
    use crate::ui::tests::{app, render};

    #[test]
    fn overlay_shows_pending_answer_and_error_with_retry() {
        let mut a = app();
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 0));
        a.update(key('b'));
        let Some(Overlay::Ask(ask)) = &mut a.overlay else {
            panic!()
        };
        ask.input = None;
        ask.entries = vec![
            Entry {
                question: "why?".into(),
                answer: Answer::Pending,
                fallback: false,
                btw: true,
                code: None,
            },
            Entry {
                question: "how?".into(),
                answer: Answer::Failed("took too long".into()),
                fallback: false,
                btw: true,
                code: None,
            },
            Entry {
                question: "who?".into(),
                answer: Answer::Done("Kiwi did.".into()),
                fallback: false,
                btw: false,
                code: None,
            },
        ];
        let screen = render(&a, 80, 24);
        for want in [
            "/btw why?",
            "Claude is answering in its window…",
            "took too long",
            "r to retry",
            "Kiwi did.",
        ] {
            assert!(screen.contains(want), "{want} in\n{screen}");
        }
    }

    #[test]
    fn a_tldr_shows_as_it_came_in_a_short_window() {
        let mut a = app();
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 0));
        a.update(key('T'));
        let Some(Overlay::Ask(ask)) = &mut a.overlay else {
            panic!()
        };
        ask.entries[0].answer = Answer::Done(
            "Pick the rate limit: 10 or 100 a minute.\nThe store in `src/limit.rs` is done.".into(),
        );
        let screen = render(&a, 120, 30);
        for want in [
            "TL;DR",
            "Pick the rate limit: 10 or 100 a minute.",
            "The store in src/limit.rs is done.",
        ] {
            assert!(screen.contains(want), "{want} in\n{screen}");
        }
        let rows = screen.lines().filter(|l| l.contains('│')).count();
        assert!(rows <= 12, "a short window, not a tall one:\n{screen}");
    }

    #[test]
    fn the_window_keeps_its_size_when_a_question_is_sent() {
        let mut a = app();
        a.queue
            .push(card(1, "/a", CardKind::Review(ReviewCard::default()), 0));
        a.update(key('b'));
        let rows = |a: &crate::app::App| {
            let screen = render(a, 120, 40);
            let at = |c| screen.lines().position(|l| l.contains(c));
            (at('╭'), at('╰'))
        };
        let typing = rows(&a);
        let Some(Overlay::Ask(ask)) = &mut a.overlay else {
            panic!()
        };
        ask.input = None;
        ask.entries = vec![Entry {
            question: "why?".into(),
            answer: Answer::Pending,
            fallback: false,
            btw: true,
            code: None,
        }];
        assert_eq!(rows(&a), typing);
        assert_eq!(typing.1.unwrap() - typing.0.unwrap(), 11);
    }

    fn key(c: char) -> Msg {
        Msg::Key(
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char(c)),
            std::time::Instant::now(),
        )
    }
}
