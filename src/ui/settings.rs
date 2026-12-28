//! `F4`: the settings window, a row per setting with its values in a line
//! and the one set marked.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::App;
use crate::settings::{SETTINGS, Setting, SettingsView};
use crate::theme::Theme;

/// Columns for a setting's name, before its values.
const LABEL: usize = 24;

pub fn render(frame: &mut Frame, area: Rect, app: &App, view: &SettingsView, t: &Theme) {
    // Tall enough for every row and the note under them.
    let short = super::window::place(area, super::window::Height::Short);
    let h = (SETTINGS.len() as u16 + 2 + super::window::INSET.1).min(area.height);
    let panel = Rect {
        y: area.y + (area.height - h) / 2,
        height: h,
        ..short
    };
    let keys: &[(&str, &str)] = if view.typing.is_some() {
        &[("Enter", "save"), ("Esc", "cancel")]
    } else {
        &[("j/k", "setting"), ("h/l", "choose"), ("Esc", "close")]
    };
    let inner = super::window::draw(frame, panel, "Settings", keys, t);
    let width = usize::from(inner.width);
    let mut lines: Vec<Line> = SETTINGS
        .iter()
        .enumerate()
        .map(|(i, s)| row(app, *s, i == view.row, width, t))
        .collect();
    lines.push(Line::raw(""));
    let setting = SETTINGS[view.row];
    let note = match (&view.typing, setting) {
        (Some(input), _) => Line::from(vec![
            Span::styled("Type a number: ", Style::new().fg(t.dim)),
            Span::styled(format!("{}▏", input.text()), Style::new().fg(t.fg)),
        ]),
        (None, Setting::ReadWpm | Setting::ActivityLogDays | Setting::TypedKept) => {
            Line::styled("Enter types a number of your own.", Style::new().fg(t.dim))
        }
        (None, Setting::Agent) => {
            Line::styled("Changes when aq starts again.", Style::new().fg(t.dim))
        }
        (None, Setting::Notifications) => Line::styled(
            "aq notify <host>, run on your desktop, shows them from a server.",
            Style::new().fg(t.dim),
        ),
        (None, Setting::PeerReviewer) => Line::styled(
            "Reviews in peer mode (M), and is never of the session's own provider.",
            Style::new().fg(t.dim),
        ),
        (None, Setting::PeerRounds) => Line::styled(
            "How often its comments go back before what is left comes to you.",
            Style::new().fg(t.dim),
        ),
        _ => Line::styled(
            "Saved to config.toml as you choose.",
            Style::new().fg(t.dim),
        ),
    };
    lines.push(note);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// The line for `setting`: its name, then at the right its values with
/// the one set marked. Values too wide for the line show as the one set
/// between arrows.
fn row(app: &App, setting: Setting, on: bool, width: usize, t: &Theme) -> Line<'static> {
    let (values, at) = app.setting_values(setting);
    let name = Style::new().fg(if on { t.acc } else { t.fg });
    let name = if on {
        name.add_modifier(Modifier::BOLD)
    } else {
        name
    };
    let set = Style::new().fg(t.fg).bg(t.sel).add_modifier(Modifier::BOLD);
    let other = Style::new().fg(t.dim);
    let mut shown: Vec<Span> = Vec::new();
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            shown.push(Span::raw(" "));
        }
        shown.push(Span::styled(
            format!(" {v} "),
            if i == at { set } else { other },
        ));
    }
    let fits = |spans: &[Span]| LABEL + spans.iter().map(Span::width).sum::<usize>() <= width;
    if !fits(&shown) {
        shown = vec![
            Span::styled("◂ ", other),
            Span::styled(format!(" {} ", values[at]), set),
            Span::styled(" ▸", other),
        ];
    }
    let used: usize = shown.iter().map(Span::width).sum();
    let label = setting.label();
    let gap = width.saturating_sub(used).max(LABEL);
    let mut spans = vec![Span::styled(format!("{label:<gap$}"), name)];
    spans.extend(shown);
    let line = Line::from(spans);
    if on {
        line.style(Style::new().bg(t.line))
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use crate::app::tests::app;
    use crate::app::{Msg, Overlay};

    #[test]
    fn every_setting_shows_with_the_value_set() {
        let mut a = app();
        a.update(Msg::Key(
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::F(4)),
            std::time::Instant::now(),
        ));
        assert!(matches!(a.overlay, Some(Overlay::Settings(_))));
        let screen = crate::ui::tests::render(&a, 100, 16);
        for label in ["Theme", "Agent for new sessions", "Keep activity (days)"] {
            assert!(screen.contains(label), "{screen}");
        }
        assert!(screen.contains("tokyo-night"), "{screen}");
        assert!(screen.contains("Claude Code"), "{screen}");
        // Too narrow for every theme: the one set, between arrows.
        let narrow = crate::ui::tests::render(&a, 60, 16);
        assert!(narrow.contains("◂  tokyo-night  ▸"), "{narrow}");
    }
}
