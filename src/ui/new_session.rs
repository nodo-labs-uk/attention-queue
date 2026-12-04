use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::input;
use super::window::Height;
use crate::new_session::{FolderPick, NewSessionDraft};
use crate::theme::Theme;
use crate::visible::push_visible;

/// `N`: the prompt box, or after Ctrl-O the folder box with its matches.
pub fn render(frame: &mut Frame, area: Rect, d: &NewSessionDraft, t: &Theme) {
    let Some(pick) = &d.folder else {
        let place = match (d.worktree, d.new) {
            (true, _) => "a new worktree of ",
            (false, true) => "the new folder ",
            (false, false) => "",
        };
        let title = format!(
            "New {} session in {place}{} (empty starts it bare)",
            d.agent.product(),
            d.name
        );
        let tab = if d.worktree {
            "same folder"
        } else {
            "own worktree"
        };
        let next = crate::model::AgentKind::ALL
            .iter()
            .cycle()
            .skip_while(|a| **a != d.agent)
            .nth(1)
            .map_or("", |a| a.product());
        let next = format!("{next} instead");
        let mut more = vec![("Ctrl-T", next.as_str()), ("Ctrl-O", "other folder")];
        if d.agent != crate::model::AgentKind::Antigravity {
            more.push(("Tab", tab));
        }
        input::render_with_keys(
            frame,
            area,
            &d.input,
            &title,
            "start",
            &more,
            t,
            Height::Short,
        );
        return;
    };
    render_folder(
        frame,
        area,
        pick,
        "Folder for the new session",
        "Not there yet: Enter names it, and it is made when the session starts",
        Height::Short,
        t,
    );
}

/// A folder box: the path being typed, with the folders matching it below.
/// `missing` is said when the typed folder is not there.
pub fn render_folder(
    frame: &mut Frame,
    area: Rect,
    pick: &FolderPick,
    title: &str,
    missing: &str,
    height: Height,
    t: &Theme,
) {
    let more = [("Tab", "complete"), ("↑/↓", "choose")];
    input::render_with_keys(frame, area, &pick.input, title, "use it", &more, t, height);
    let rows = input::below_first_row(area, height);
    if rows.height == 0 {
        return;
    }
    let dim = Style::new().fg(t.dim);
    let typed = pick.input.text();
    let (note, names) = match pick.listing() {
        None => (Line::styled("Reading…", dim), &[][..]),
        Some(l) => {
            let note = match (l.exists, typed.trim().is_empty(), l.names.is_empty()) {
                (_, true, _) => Line::raw(""),
                (false, ..) => Line::styled(missing.to_string(), Style::new().fg(t.hi)),
                (true, _, true) => Line::styled("No folders inside", dim),
                (true, _, false) => Line::raw(""),
            };
            (note, &l.names[..])
        }
    };
    let mut lines = vec![note];
    // Keeps the chosen match in view.
    let room = rows.height as usize - 1;
    let top = pick.cursor.map_or(0, |c| (c + 1).saturating_sub(room));
    for (i, name) in names.iter().enumerate().skip(top).take(room) {
        // A folder can be named anything, so its name is shown as visible text.
        let mut shown = String::from(" ");
        name.chars().for_each(|c| push_visible(c, &mut shown));
        shown.push_str("/ ");
        let style = if pick.cursor == Some(i) {
            Style::new().fg(t.bg).bg(t.acc).add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(t.fg)
        };
        lines.push(Line::styled(shown, style));
    }
    frame.render_widget(Paragraph::new(lines), rows);
}
