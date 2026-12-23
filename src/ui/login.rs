//! The login card: what the agent says, and what logging in does.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use super::quiz::wrap;
use super::window_of;
use crate::app::{App, project_name};
use crate::login::LoginCard;
use crate::model::Card;
use crate::visible::visible_code;

/// The widest the card's text runs, and the narrowest the card is drawn.
const MEASURE: usize = 76;
const NARROWEST: usize = 44;

/// The card's keys, on it and in the keys row.
pub const KEYS: [(&str, &str); 4] = [
    ("Enter", "log in"),
    ("F", "another agent"),
    ("g", "go to window"),
    ("x", "do it there"),
];

pub fn render(frame: &mut Frame, area: Rect, app: &App, card: &Card, lc: &LoginCard) {
    let t = app.theme();
    let dim = Style::new().fg(t.dim);
    let what = if lc.ask.turn_failed {
        "Once you log in, the session restarts and carries on."
    } else {
        "Once you log in, the session restarts."
    };
    let head = Line::from(vec![
        Span::styled(
            project_name(&card.checkout),
            Style::new().fg(t.fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("  window {}", window_of(app, card)), dim),
    ]);
    let said = visible_code(&lc.ask.text);
    let keys = Line::from(
        KEYS.iter()
            .flat_map(|(k, label)| super::keys::cap(k, label, t))
            .collect::<Vec<_>>(),
    );
    let width = [
        head.width(),
        said.chars().count(),
        what.chars().count(),
        keys.width(),
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
    .clamp(NARROWEST, MEASURE)
    .min(usize::from(area.width.saturating_sub(4)))
    .max(1);
    let wrapped = |text: &str, style: Style| {
        wrap(text, width, "")
            .into_iter()
            .map(move |l| Line::styled(l, style))
    };
    let mut lines = vec![head, Line::raw("")];
    lines.extend(wrapped(&said, Style::new().fg(t.fg)));
    lines.push(Line::raw(""));
    lines.extend(wrapped(what, dim));
    lines.push(Line::raw(""));
    // On a narrow screen the keys take more than one row.
    let keys_rows = keys.width().div_ceil(width);
    let height = lines.len() + keys_rows;
    lines.push(keys);
    let inner = super::confirm::card_box(
        frame,
        area,
        &format!("{} is logged out", lc.kind.product()),
        (width as u16, height as u16),
        t,
    );
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}
