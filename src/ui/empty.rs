use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Margin, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Wrap};

use crate::agents::Agent;
use crate::app::{App, project_name};
use crate::model::{AgentId, Mode};
use crate::question::{Kind, Row, flow, markdown_rows};
use crate::theme::Theme;
use crate::transcript::Said;
use crate::ui::question::kind_style;
use crate::visible::{cols, push_visible, wrap_words};

/// With agents: a strip of tabs, one per agent, and the picked agent's
/// screen filling the rest. Without: a short note in the middle.
pub fn render(frame: &mut Frame, area: Rect, app: &App) {
    let t = app.theme();
    let Some(picked) = app.picked_agent() else {
        let lines = vec![
            Line::styled(
                "Nothing needs you.",
                Style::new().fg(t.fg).add_modifier(Modifier::BOLD),
            ),
            Line::styled("No agent sessions found in tmux.", Style::new().fg(t.dim)),
        ];
        let w = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
        let block = super::input::centred(area, (w, 2));
        frame.render_widget(Paragraph::new(lines), block);
        return;
    };
    if app.zen {
        // No tabs; the session sits in the cards' column, with its caption.
        let column = zen_column(area, app);
        let [cap, live] =
            Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(column);
        frame.render_widget(Paragraph::new(caption(app, picked, cap.width)), cap);
        render_live(frame, live, app);
        return;
    }
    let rows = tab_rows(app, &picked.id, area.width);
    // A row of the strip's colour above and below the tabs sets them apart.
    let [strip, live] = Layout::vertical([
        Constraint::Length(rows.len() as u16 + 2),
        Constraint::Fill(1),
    ])
    .areas(area);
    frame.render_widget(Block::new().style(Style::new().bg(t.panel)), strip);
    frame.render_widget(Paragraph::new(rows), strip.inner(Margin::new(0, 1)));
    // A caption names the session; the live screen takes the rest, a row
    // shorter, so its last line stays in view.
    let [cap, live] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(live);
    frame.render_widget(Paragraph::new(caption(app, picked, cap.width)), cap);
    // Full width: agents' panes are usually as wide as this one, and their
    // lines are already wrapped to it, so any margin would wrap them again.
    render_live(frame, live, app);
}

/// One tab per agent in window order, flowed into as many rows of `width`
/// as they need. Each tab is a pill: the picked one filled in the accent
/// colour, the others on a quiet fill. Waiting is a filled dot, working a
/// hollow dimmed one, so the state does not rest on colour.
/// With agents in more than one row (a workspace, else a tmux session),
/// each starts a row of its own, led by its name in a column of one width,
/// so the tabs of every row start together.
fn tab_rows(app: &App, picked: &AgentId, width: u16) -> Vec<Line<'static>> {
    let t = app.theme();
    let agents = app.agents_in_order();
    let one_row = agents.iter().all(|a| a.row() == agents[0].row());
    // The group column: the widest name, then two spaces.
    let lead = if one_row {
        0
    } else {
        agents
            .iter()
            .map(|a| visible(a.row()).chars().count())
            .max()
            .unwrap_or(0)
            + 2
    };
    let labels: Vec<String> = agents.iter().map(|a| tab_label(app, a)).collect();
    // Every tab as wide as the widest, so the tabs of each row line up in
    // columns; a label too wide for the screen keeps its own width.
    let cell = labels
        .iter()
        .map(|l| Span::raw(l.as_str()).width())
        .max()
        .unwrap_or(0)
        .min((width as usize).saturating_sub(lead + 8));
    let mut rows: Vec<Line> = Vec::new();
    let mut group: Option<&str> = None;
    for (a, label) in agents.iter().zip(labels) {
        if group != Some(a.row()) {
            group = Some(a.row());
            let name = if one_row {
                String::new()
            } else {
                visible(a.row())
            };
            rows.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    format!("{name:<lead$}"),
                    Style::new().fg(t.dim).add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        let on = &a.id == picked;
        let dot = if a.waiting { "●" } else { "○" };
        let pad = cell.saturating_sub(Span::raw(label.as_str()).width());
        let label = format!("{label}{} ", " ".repeat(pad));
        let spans = if on {
            let style = Style::new().fg(t.bg).bg(t.acc).add_modifier(Modifier::BOLD);
            vec![
                Span::styled(format!(" {dot}"), style),
                Span::styled(label, style),
            ]
        } else {
            let pill = Style::new().bg(t.line);
            // The name stays readable on the fill in every theme; the
            // dot carries the state.
            let dot_fg = if a.waiting { t.hi } else { t.dim };
            vec![
                Span::styled(format!(" {dot}"), pill.fg(dot_fg)),
                Span::styled(label, pill.fg(t.fg)),
            ]
        };
        let w: usize = spans.iter().map(Span::width).sum();
        let row = rows.last_mut().expect("a row");
        if row.width() + w > width as usize && row.width() > 2 + lead {
            rows.push(Line::raw(" ".repeat(2 + lead)));
        }
        let row = rows.last_mut().expect("a row");
        row.spans.extend(spans);
        row.spans.push(Span::raw("  "));
    }
    rows
}

/// A tab's text: window number, name, project when it differs, a mode
/// other than review, a permission mode other than auto, and a queued
/// message.
fn tab_label(app: &App, a: &Agent) -> String {
    // A program can name its own window, so names are shown as visible text.
    let name = visible(&a.window_name);
    let project = visible(&agent_project(a));
    let mut label = format!(" {} {name}", a.window_index);
    if project != name {
        label.push_str(&format!(" {project}"));
    }
    // Only a mode other than the default is worth a word on the tab.
    let mode = a.checkout.as_ref().map(|c| app.config.mode_for(c));
    if let Some(m) = mode.filter(|m| *m != app.config.default_mode) {
        label.push_str(match m {
            Mode::Review => " · review",
            Mode::Step => " · step",
            Mode::Quiz => " · quiz",
            Mode::Peer => " · peer",
            Mode::Vibe => " · vibe",
        });
    }
    if let Some(state) = app.peer_state(&a.id) {
        label.push_str(&format!(" · {state}"));
    }
    // Auto is how sessions usually run: only another mode is shown.
    if a.permission_mode != Some("auto") {
        label.push_str(permission_mark(a));
    }
    if app.prompt_waiting(&a.id) {
        // Typed text in its box holds the message back: say so.
        label.push_str(if app.prompt_has_text(&a.id) {
            " queued: clear its prompt"
        } else {
            " queued"
        });
    }
    label
}

/// Claude Code's permission mode, with the mark its footer uses, after a
/// space; empty when it is not known.
fn permission_mark(a: &Agent) -> &'static str {
    match a.permission_mode {
        Some("auto") => " ⏵⏵ auto",
        Some("accept edits") => " ⏵⏵ edits",
        Some("plan") => " ⏸ plan",
        Some("manual") => " ⏸ manual",
        _ => "",
    }
}

/// The dim line over the live screen: which session it is, its window and
/// permission mode, and whether it waits on you, then a rule to the edge.
fn caption(app: &App, a: &Agent, width: u16) -> Line<'static> {
    let t = app.theme();
    let mut parts = vec![
        visible(&agent_project(a)),
        format!("window {}", a.window_index),
    ];
    let mark = permission_mark(a).trim_start();
    if !mark.is_empty() {
        parts.push(mark.to_string());
    }
    parts.push(
        if a.waiting {
            "waiting for you"
        } else {
            "working"
        }
        .to_string(),
    );
    let text = format!(" {} ", parts.join(" · "));
    let rule = (width as usize).saturating_sub(text.chars().count());
    Line::from(vec![
        Span::styled(text, Style::new().fg(t.dim)),
        Span::styled("─".repeat(rule), Style::new().fg(t.dim)),
    ])
}

/// The picked agent's screen as last read, its bottom rows, where its
/// latest output is. Scrolled up, its conversation instead.
fn render_live(frame: &mut Frame, area: Rect, app: &App) {
    if app.live_scroll > 0 {
        render_conversation(frame, area, app);
        return;
    }
    let t = app.theme();
    let lines: Vec<Line> = match app.picked_preview() {
        None => vec![Line::styled("Reading the screen…", Style::new().fg(t.dim))],
        Some(Err(e)) => vec![Line::styled(e.clone(), Style::new().fg(t.hi))],
        Some(Ok(text)) => {
            // Wrapped to the area, so the bottom rows are counted after wrapping.
            let rows = live_rows(text, area.width as usize);
            let skip = rows.len().saturating_sub(area.height as usize);
            rows[skip..].iter().map(|r| styled_line(r, t)).collect()
        }
    };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
}

/// The column the session gets in zen mode: the cards', or a wider one
/// when its screen has a table that does not fit there.
fn zen_column(area: Rect, app: &App) -> Rect {
    let column = super::text_card_area(area);
    let table = match app.picked_preview() {
        Some(Ok(text)) if app.live_scroll == 0 => live_lines(text)
            .iter()
            .filter(|l| is_table_row(l))
            .map(|l| l.iter().map(|&(_, c)| cols(c)).sum::<usize>())
            .max()
            .unwrap_or(0),
        _ => 0,
    };
    let width = (table as u16)
        .min(area.width.saturating_sub(4))
        .max(column.width);
    Rect {
        x: area.x + (area.width - width) / 2,
        width,
        ..column
    }
}

/// How wide the conversation view is on a screen `width` wide.
pub fn conversation_width(app: &App, width: u16) -> usize {
    let area = Rect::new(0, 0, width, 1);
    let area = if app.zen {
        super::text_card_area(area)
    } else {
        area
    };
    area.width as usize
}

fn styled_line(row: &Row, t: &Theme) -> Line<'static> {
    let span = |(kind, text): &(Kind, String)| Span::styled(text.clone(), kind_style(*kind, t));
    Line::from(row.iter().map(span).collect::<Vec<_>>())
}

/// The lines of a session's screen, read with its colours, down to its
/// input box. Only bold is kept of the colours.
fn live_lines(screen: &str) -> Vec<Vec<(Kind, char)>> {
    let plain = crate::agents::plain_screen(screen);
    let shown = without_input_box(&plain).len();
    let mut bold = false;
    screen
        .lines()
        .take(shown)
        .map(|l| live_line(l, &mut bold))
        .collect()
}

/// A line of a table as Claude Code draws it, with a border at both ends.
fn is_table_row(line: &[(Kind, char)]) -> bool {
    let first = line.iter().map(|&(_, c)| c).find(|c| *c != ' ');
    let last = line.last().map(|&(_, c)| c);
    matches!(first, Some('┌' | '├' | '│' | '└')) && matches!(last, Some('┐' | '┤' | '│' | '┘'))
}

/// The session's screen as rows of `width` columns. Its own terminal may be
/// wider: text goes on at a space on the next row, under where it began,
/// and a table or a rule, which would fall apart, is cut.
fn live_rows(screen: &str, width: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    for line in live_lines(screen) {
        let wide = line.iter().map(|&(_, c)| cols(c)).sum::<usize>() > width;
        let rule = line.iter().all(|&(_, c)| c == '─');
        if wide && (rule || is_table_row(&line)) {
            let mut used = 1;
            let mut cut: Vec<(Kind, char)> = line
                .iter()
                .copied()
                .take_while(|&(_, c)| {
                    used += cols(c);
                    used <= width
                })
                .collect();
            cut.push((Kind::Plain, if rule { '─' } else { '…' }));
            flow(&cut, &[], 0, width, &mut rows);
            continue;
        }
        let indent = line.iter().take_while(|&&(_, c)| c == ' ').count();
        let (lead, text) = line.split_at(indent);
        // Under the text of a reply, a prompt or a bullet, not its mark.
        let marked = matches!(text, [(_, '●' | '❯' | '-' | '•' | '⎿'), (_, ' '), ..]);
        let hang = (indent + if marked { 2 } else { 0 }).min(width / 2);
        flow(lead, text, hang, width, &mut rows);
    }
    rows
}

/// What a row of the conversation view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    User,
    Claude,
    Tool,
    Gap,
}

/// The conversation as rows of `width`: a prompt marked `❯`, a reply `●`,
/// a tool call `⎿`, with a blank row before each prompt and reply. A
/// reply's Markdown is read, as on a card.
pub fn conversation_rows(said: &[Said], width: usize) -> Vec<(RowKind, Row)> {
    let mut rows = Vec::new();
    for s in said {
        let (kind, mark, text) = match s {
            Said::User(t) => (RowKind::User, "❯ ", t),
            Said::Claude(t) => (RowKind::Claude, "● ", t),
            Said::Tool(t) => (RowKind::Tool, "  ⎿ ", t),
        };
        if kind != RowKind::Tool && !rows.is_empty() {
            rows.push((RowKind::Gap, Row::new()));
        }
        let indent = " ".repeat(mark.chars().count());
        let room = width.saturating_sub(indent.len()).max(1);
        let mut first = true;
        let mut put = |mut row: Row| {
            let lead = if first { mark } else { indent.as_str() };
            first = false;
            row.insert(0, (Kind::Plain, lead.to_string()));
            rows.push((kind, row));
        };
        if kind == RowKind::Claude {
            markdown_rows(text, room).into_iter().for_each(&mut put);
            continue;
        }
        for line in text.lines() {
            wrap_words(&visible(line.trim_end()), room, &mut |r| {
                put(vec![(Kind::Plain, r)]);
            });
        }
    }
    rows
}

/// The picked agent's conversation, scrolled up `live_scroll - 1` rows from
/// its end, with a row saying how to get back to the live screen.
fn render_conversation(frame: &mut Frame, area: Rect, app: &App) {
    let t = app.theme();
    let dim = Style::new().fg(t.dim);
    let said = match app.picked_conversation() {
        None => {
            let note = Line::styled("Reading the conversation…", dim);
            frame.render_widget(Paragraph::new(note), area);
            return;
        }
        Some(Err(e)) => {
            let note = Line::styled(e.clone(), Style::new().fg(t.hi));
            frame.render_widget(Paragraph::new(note), area);
            return;
        }
        Some(Ok(said)) => said,
    };
    let rows = conversation_rows(said, area.width as usize);
    // The last row is the way back.
    let height = (area.height as usize).saturating_sub(1);
    let back = (app.live_scroll - 1).min(rows.len().saturating_sub(height));
    let end = rows.len() - back;
    let mut lines: Vec<Line> = rows[end.saturating_sub(height)..end]
        .iter()
        .map(|(kind, row)| {
            let style = match kind {
                RowKind::Claude => return styled_line(row, t),
                RowKind::User => Style::new().fg(t.acc).add_modifier(Modifier::BOLD),
                RowKind::Tool | RowKind::Gap => dim,
            };
            let text: String = row.iter().map(|(_, s)| s.as_str()).collect();
            Line::styled(text, style)
        })
        .collect();
    let more = if back > 0 {
        format!("↓ {back} more rows · G back to the live screen")
    } else {
        "↓ the live screen · G or scroll down".to_string()
    };
    lines.resize(height, Line::raw(""));
    lines.push(Line::styled(more, Style::new().fg(t.bg).bg(t.dim)));
    frame.render_widget(Paragraph::new(lines), area);
}

/// `s` with control and invisible characters spelled out, so text from an
/// agent cannot move the cursor, recolour the terminal or reorder what is
/// shown.
pub(crate) fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    s.chars().for_each(|c| push_visible(c, &mut out));
    out
}

/// A row of the session's screen as its terminal draws it, in bold where
/// that is; `bold` goes on from one line to the next. Claude Code pads its
/// marks with non-breaking spaces, which a terminal shows as spaces. Other
/// hidden characters are spelled out.
fn live_line(line: &str, bold: &mut bool) -> Vec<(Kind, char)> {
    let mut out: Vec<(Kind, char)> = Vec::new();
    for (i, part) in line.split('\x1b').enumerate() {
        // Put back what the split took, so one place knows the escapes.
        let escaped = if i == 0 {
            part.to_string()
        } else {
            if let Some((sgr, _)) = part.strip_prefix('[').and_then(|p| p.split_once('m'))
                && sgr.chars().all(|c| c.is_ascii_digit() || c == ';')
            {
                *bold = bold_after(sgr, *bold);
            }
            format!("\x1b{part}")
        };
        let text = visible(&crate::agents::strip_escapes(&escaped).replace('\u{a0}', " "));
        let kind = if *bold { Kind::Bold } else { Kind::Plain };
        out.extend(text.chars().map(|c| (kind, c)));
    }
    let end = out.iter().rposition(|&(_, c)| !c.is_whitespace());
    out.truncate(end.map_or(0, |e| e + 1));
    out
}

/// Whether text is bold after the colour codes `sgr`.
fn bold_after(sgr: &str, mut bold: bool) -> bool {
    let mut codes = sgr.split(';');
    while let Some(code) = codes.next() {
        match code {
            "1" => bold = true,
            "" | "0" | "22" => bold = false,
            // A colour's own numbers are not codes.
            "38" | "48" => match codes.next() {
                Some("5") => drop(codes.next()),
                Some("2") => drop(codes.nth(2)),
                _ => {}
            },
            _ => {}
        }
    }
    bold
}

/// The screen's lines down to Claude Code's input box: the rule above its
/// last `❯` line, the prompt, and the status lines under it are left out,
/// since the message box here takes their place. A screen without that box
/// (a menu open, another program) is kept whole.
fn without_input_box(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    match crate::agents::input_row(&lines) {
        Some(p) => lines[..p - 1].to_vec(),
        None => lines,
    }
}

fn agent_project(a: &Agent) -> String {
    match &a.checkout {
        Some(c) => project_name(c),
        None => a.cwd.file_name().map_or_else(
            || a.cwd.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::without_input_box;
    use crate::question::{Kind, Row};

    fn text(row: &Row) -> String {
        row.iter().map(|(_, s)| s.as_str()).collect()
    }

    #[test]
    fn agent_text_is_shown_with_controls_spelled_out() {
        use crate::transcript::Said;
        let said = [Said::Claude("ok \u{1b}[2J\u{202e}gnp.exe".into())];
        let rows = super::conversation_rows(&said, 80);
        let all: String = rows.iter().map(|(_, r)| text(r)).collect();
        assert!(
            !all.contains('\u{1b}') && !all.contains('\u{202e}'),
            "{all:?}"
        );
        assert!(all.contains("^[") && all.contains("\\u{202e}"), "{all:?}");
    }

    #[test]
    fn the_live_screen_shows_a_non_breaking_space_as_the_terminal_does() {
        let line = |s: &str| -> String {
            let chars = super::live_line(s, &mut false);
            chars.into_iter().map(|(_, c)| c).collect()
        };
        assert_eq!(line("  ⎿ \u{a0}Added 6 lines  "), "  ⎿  Added 6 lines");
        assert_eq!(line("x\u{202e}y"), "x\\u{202e}y", "still spelled out");
    }

    #[test]
    fn a_scrolled_back_reply_shows_its_markdown_as_style() {
        use crate::transcript::Said;
        let reply = "**They cost** the `same`.\n\n| Plan | Price |\n|---|---|\n| Plus | $20 |";
        let said = [
            Said::User("what of **this**?".into()),
            Said::Claude(reply.into()),
        ];
        let rows = super::conversation_rows(&said, 40);
        let lines: Vec<String> = rows.iter().map(|(_, r)| text(r)).collect();
        assert_eq!(
            lines,
            [
                "❯ what of **this**?",
                "",
                "● They cost the same.",
                "  ",
                "  Plan │ Price",
                "  ─────┼──────",
                "  Plus │ $20",
            ]
        );
        assert!(rows[2].1.contains(&(Kind::Bold, "They cost".into())));
        assert!(rows[2].1.contains(&(Kind::Code, "same".into())));
    }

    #[test]
    fn the_live_screen_keeps_bold_and_breaks_between_words() {
        // 38;5;1 is a colour, and bold goes on over the end of a line.
        let screen = "● \u{1b}[1mBold\u{1b}[0m \u{1b}[38;5;1mred one two\u{1b}[39m\n\u{1b}[1ma\nb\u{1b}[22mc\n";
        let rows = super::live_rows(screen, 14);
        let lines: Vec<String> = rows.iter().map(text).collect();
        assert_eq!(lines, ["● Bold red one", "  two", "a", "bc"]);
        assert_eq!(rows[0][1], (Kind::Bold, "Bold".into()));
        assert_eq!(rows[0][2], (Kind::Plain, " red one".into()));
        assert_eq!(rows[3][0], (Kind::Bold, "b".into()));
    }

    #[test]
    fn a_live_table_widens_the_zen_column_or_is_cut_never_wrapped() {
        use crate::app::tests::{agent, app};
        let cell = "x".repeat(120);
        let screen = format!("  │ {cell} │\n  ├─{}─┤\nend", "─".repeat(120));
        let mut a = app();
        a.agents = vec![agent("%1", 1, "api", "/w/api", true)];
        a.zen = true;
        a.preview = Some(crate::app::Preview {
            pane: "%1".into(),
            text: Ok(screen.clone()),
        });
        let shown = crate::ui::tests::render(&a, 190, 20);
        assert!(shown.contains(&format!("│ {cell} │")), "{shown}");
        let rows = super::live_rows(&screen, 60);
        assert_eq!(rows.len(), 3);
        assert_eq!(text(&rows[0]).chars().count(), 60);
        assert!(text(&rows[0]).ends_with("x…"));
    }

    #[test]
    fn input_box_and_status_lines_are_left_out() {
        let screen = "● Done.\n\n❯ earlier prompt in the history\n● More.\n─────\n❯ half typed\n─────\n  ctx:11% Opus\n";
        assert_eq!(
            without_input_box(screen),
            ["● Done.", "", "❯ earlier prompt in the history", "● More."]
        );
        // No rule above the last ❯ (a menu, another program): all kept.
        let menu = "Allow this?\n❯ 1. Yes\n  2. No";
        assert_eq!(
            without_input_box(menu),
            ["Allow this?", "❯ 1. Yes", "  2. No"]
        );
    }
}
