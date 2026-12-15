//! The `:` box: the command being typed, with the commands it matches
//! below, each with the key that does the same.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::input::{self, TextInput};
use super::window::Height;
use crate::theme::Theme;

pub fn render(frame: &mut Frame, area: Rect, input: &TextInput, t: &Theme) {
    let typed = input.text();
    // The rest of the one command that matches, in lighter text.
    let ghost = crate::command::completion(&typed)
        .and_then(|name| name.strip_prefix(typed.trim()))
        .filter(|_| typed.trim_start() == typed);
    let more = [("Tab", "complete")];
    input::render_with_ghost(
        frame,
        area,
        input,
        "Command",
        "run",
        &more,
        ghost,
        t,
        Height::Short,
    );
    let rows = input::below_first_row(area, Height::Short);
    if rows.height == 0 {
        return;
    }
    let name = Style::new().fg(t.fg).add_modifier(Modifier::BOLD);
    let key = Style::new().fg(t.key);
    let dim = Style::new().fg(t.dim);
    let mut lines = vec![Line::raw("")];
    let mut found = crate::command::matching(&typed).peekable();
    if found.peek().is_none() {
        lines.push(Line::styled(
            "No command starts like that",
            Style::new().fg(t.hi),
        ));
    }
    for (command, _, k, what) in found {
        lines.push(Line::from(vec![
            Span::styled(format!(" {command:<10}"), name),
            Span::styled(format!("{k:<4}"), key),
            Span::styled(*what, dim),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), rows);
}
