//! The permission card: which tool wants what, and the keys that answer it.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::App;
use crate::flag::{Flag, FlagKind, FlagState};
use crate::permission::{GIST_ROWS, Gist, Held, LineKind, PermissionCard};
use crate::theme::Theme;
use crate::visible::{cols, visible_code, visible_lines, wrap_words};

/// How a row of the band is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandRow {
    /// The first row, on a strip tinted in the kind's colour: the mark and
    /// label (its first `label` characters) in that colour, then what is
    /// involved, and from character `aside` on, a quieter aside.
    Head {
        kind: FlagKind,
        label: usize,
        aside: Option<usize>,
    },
    /// The summary, in plain text.
    Text,
    /// What the facts say would be lost, in the colour of removed lines.
    Conflict,
    Dim,
    /// aq could not check the call; on a strip tinted in the warning colour.
    Unchecked,
}

/// `row` cut to fit `width` columns, ending in `…`.
fn cut(mut row: String, width: usize) -> String {
    while row.chars().map(cols).sum::<usize>() >= width.max(1) {
        row.pop();
    }
    row.push('…');
    row
}

/// `text` on one line, as rows of at most `width` columns.
fn wrapped(text: &str, width: usize) -> Vec<String> {
    let line = visible_lines(text.trim()).join(" ");
    let mut rows = Vec::new();
    if line.is_empty() {
        return rows;
    }
    wrap_words(&line, width, &mut |row| rows.push(row));
    rows
}

/// The band of a held card as at most `GIST_ROWS + 2` rows (a flag) or `GIST_ROWS + 1` (unchecked) of `width`
/// columns, and never fewer than one, even when `room` is 0. When there
/// are too many rows, the first and the conflict stay, then the others in
/// order; a row that is cut ends in `…`.
pub fn band_rows(held: &Held, width: usize, room: usize) -> Vec<(BandRow, String)> {
    match held {
        Held::Unchecked(why) => {
            let room = room.clamp(1, GIST_ROWS as usize + 1);
            let mut rows = Vec::new();
            let text = visible_lines(&format!("aq could not check this: {why}")).join(" ");
            wrap_words(&text, width, &mut |row| rows.push(row));
            if rows.len() > room {
                rows.truncate(room);
                if let Some(last) = rows.pop() {
                    rows.push(cut(last, width));
                }
            }
            rows.into_iter().map(|r| (BandRow::Unchecked, r)).collect()
        }
        Held::Flagged(flag) => flag_rows(flag, width, room),
    }
}

/// The band's rows as a held card draws them in `band`.
pub fn band_on(held: &Held, band: Rect) -> Vec<(BandRow, String)> {
    let room = if band.height >= 2 { band.height - 1 } else { 1 };
    let mut rows = band_rows(held, band.width as usize, room as usize);
    rows.truncate(band.height as usize);
    rows
}

/// The band of a flagged card, as `band_rows` lays it out.
pub fn flag_rows(flag: &Flag, width: usize, room: usize) -> Vec<(BandRow, String)> {
    let room = room.clamp(1, GIST_ROWS as usize + 2);
    let mark = match flag.kind {
        FlagKind::SomeoneElse => "▌▌",
        FlagKind::HighStakes => "▲",
    };
    let label = visible_lines(&format!("{mark} {}", flag.label)).join(" ");
    let target = visible_lines(&flag.target).join(" ");
    // "PR #5 by Timonsc (outside your org)": the bracketed end is an aside.
    let (subject, aside) = match target.strip_suffix(')').and_then(|t| t.rsplit_once(" (")) {
        Some((subject, aside)) => (subject.to_string(), Some(aside.to_string())),
        None => (target, None),
    };
    let mut head = label.clone();
    if !subject.is_empty() {
        head.push_str("  ");
        head.push_str(&subject);
    }
    let aside_at = aside.as_ref().map(|a| {
        head.push_str("  ");
        let at = head.chars().count();
        head.push_str(a);
        at
    });
    if head.chars().map(cols).sum::<usize>() > width {
        head = cut(head, width);
    }
    let mut others: Vec<(BandRow, String)> = Vec::new();
    // What a PR is comes from the facts, so it shows while Haiku checks.
    if !flag.about.is_empty() {
        others.extend(
            wrapped(&flag.about, width)
                .into_iter()
                .map(|r| (BandRow::Dim, r)),
        );
    }
    if flag.pending {
        others.push((BandRow::Dim, "Checking…".into()));
    } else {
        others.extend(
            wrapped(&flag.summary, width)
                .into_iter()
                .map(|r| (BandRow::Text, r)),
        );
    }
    let mut conflict = wrapped(&flag.warning, width);
    // The head and the conflict's first row stay; the others share the rest.
    let spare = (room.saturating_sub(1)).saturating_sub(conflict.len().min(1));
    let others_cut = others.len() > spare;
    others.truncate(spare);
    if others_cut {
        match others.last_mut() {
            Some((_, last)) => *last = cut(std::mem::take(last), width),
            None => head = cut(head, width),
        }
    }
    let left = room.saturating_sub(1 + others.len());
    let conflict_cut = conflict.len() > left;
    conflict.truncate(left);
    if conflict_cut && let Some(last) = conflict.last_mut() {
        *last = cut(std::mem::take(last), width);
    }
    let head_row = BandRow::Head {
        kind: flag.kind,
        label: label.chars().count(),
        aside: aside_at,
    };
    let mut rows = vec![(head_row, head)];
    rows.extend(others);
    rows.extend(conflict.into_iter().map(|r| (BandRow::Conflict, r)));
    rows
}

/// `text` split after its first `n` characters.
fn split_at_char(text: &str, n: usize) -> (String, String) {
    let at = text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    (text[..at].to_string(), text[at..].to_string())
}

/// A band row as styled spans.
fn band_line(kind: BandRow, text: String, t: &Theme) -> Line<'static> {
    let dim = Style::new().fg(t.dim);
    match kind {
        BandRow::Head { kind, label, aside } => {
            let (mark, rest) = split_at_char(&text, label);
            let (subject, aside) = match aside {
                Some(at) => split_at_char(&rest, at.saturating_sub(label)),
                None => (rest, String::new()),
            };
            Line::from(vec![
                Span::styled(
                    mark,
                    Style::new()
                        .fg(t.flag_colour(kind))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(subject, Style::new().fg(t.fg)),
                Span::styled(aside, dim),
            ])
        }
        BandRow::Text => Line::styled(text, Style::new().fg(t.fg)),
        BandRow::Conflict => Line::styled(text, Style::new().fg(t.del)),
        BandRow::Dim => Line::styled(text, dim),
        BandRow::Unchecked => {
            Line::styled(text, Style::new().fg(t.hi).add_modifier(Modifier::BOLD))
        }
    }
}

/// Draws the band's `rows` from the top of `text`, each strip row tinted
/// across `strip` (its column and width), so the strip can run wider than
/// the text. Returns how many rows it drew.
fn draw_band(
    frame: &mut Frame,
    text: Rect,
    strip: (u16, u16),
    rows: Vec<(BandRow, String)>,
    t: &Theme,
) -> u16 {
    let n = (rows.len() as u16).min(text.height);
    for (i, (kind, _)) in rows.iter().enumerate().take(n as usize) {
        let tint = match kind {
            BandRow::Head { kind, .. } => t.tint(t.flag_colour(*kind)),
            BandRow::Unchecked => t.tint(t.hi),
            _ => continue,
        };
        let row = Rect::new(strip.0, text.y + i as u16, strip.1, 1);
        frame.render_widget(Block::new().style(Style::new().bg(tint)), row);
    }
    let lines: Vec<Line> = rows
        .into_iter()
        .take(n as usize)
        .map(|(kind, text)| band_line(kind, text, t))
        .collect();
    frame.render_widget(Paragraph::new(lines), Rect { height: n, ..text });
    n
}

/// The rows `flag_band` takes at most at `width`, for sizing a card.
pub fn flag_band_height(state: &FlagState, width: usize) -> u16 {
    match state {
        FlagState::None => 0,
        FlagState::Checking => 1,
        FlagState::Flagged(flag) => {
            flag_rows(flag, width, usize::from(GIST_ROWS) + 2).len() as u16 + 1
        }
    }
}

/// The top of a question or option-menu card's `body`: one dim row while
/// it is checked, the band and a blank row once it is flagged. Returns the
/// rest of `body`.
pub fn flag_band(frame: &mut Frame, body: Rect, app: &App, state: &FlagState) -> Rect {
    let lines = match state {
        FlagState::None => return body,
        FlagState::Checking => vec![Line::styled(
            "Checking whether this involves others…",
            Style::new().fg(app.theme().dim),
        )],
        FlagState::Flagged(flag) => {
            let room = usize::from(body.height.saturating_sub(2));
            let rows = flag_rows(flag, usize::from(body.width), room);
            let n = draw_band(frame, body, (body.x, body.width), rows, app.theme());
            // A blank row between the band and the text.
            let used = (n + 1).min(body.height);
            return Rect {
                y: body.y + used,
                height: body.height - used,
                ..body
            };
        }
    };
    let [band, rest] =
        Layout::vertical([Constraint::Length(lines.len() as u16), Constraint::Fill(1)]).areas(body);
    frame.render_widget(Paragraph::new(lines), band);
    rest
}

/// The card: a held card's band or Haiku's summary, then the call on a
/// panel (the tool's name, then what it would do), and the keys. Under a
/// summary the panel holds the tool's name alone until `v` shows the rest.
/// A card shorter than its area sits in the middle of it, as question
/// cards do.
pub fn render(frame: &mut Frame, area: Rect, app: &App, pc: &PermissionCard) {
    let t = app.theme();
    let areas = crate::permission::card_areas(area, pc.held.is_some(), pc.gist_max());
    let [band, caption, body, gist, more, keys] = areas;
    let band_rows = pc.held.as_ref().map(|held| band_on(held, band));
    let gist_rows: Vec<String> = if band_rows.is_none() && gist.height > 0 {
        pc.gist_rows(body.width as usize, usize::from(gist.height - 1))
    } else {
        Vec::new()
    };
    // The band's or the summary's rows and a blank row, then the panel.
    let head = match &band_rows {
        Some(rows) => rows.len() as u16 + 1,
        None if gist.height > 0 => gist_rows.len() as u16 + 1,
        None => 0,
    };
    let folded = crate::permission::folded(&areas, pc);
    let rows = if folded {
        Vec::new()
    } else {
        pc.body_rows(body.width as usize)
    };
    let top = pc
        .scroll
        .min(rows.len().saturating_sub(body.height as usize));
    let shown_rows = (rows.len() - top).min(body.height as usize) as u16;
    let hidden = rows.len().saturating_sub(top + body.height as usize);
    let marker = u16::from(folded || hidden > 0);
    // Rows from the top of the card to the marker's row, and what is used.
    let room = more.y + 1 - band.y;
    let used = head + caption.height + shown_rows + marker;
    let y0 = band.y + room.saturating_sub(used) / 2;
    if let Some(rows) = band_rows {
        draw_band(frame, Rect { y: y0, ..band }, (area.x, area.width), rows, t);
    } else if !gist_rows.is_empty() {
        let style = match pc.gist {
            Gist::Done(_) => Style::new().fg(t.fg).add_modifier(Modifier::ITALIC),
            Gist::Pending | Gist::Failed(_) => Style::new().fg(t.dim),
        };
        let n = gist_rows.len() as u16;
        let lines: Vec<Line> = gist_rows.into_iter().map(Line::from).collect();
        frame.render_widget(
            Paragraph::new(lines).style(style),
            Rect::new(body.x, y0, body.width, n),
        );
    }
    let caption = Rect {
        y: y0 + head,
        ..caption
    };
    let body = Rect {
        y: caption.y + caption.height,
        height: shown_rows,
        ..body
    };
    let more = Rect {
        y: (body.y + shown_rows).min(more.y),
        ..more
    };
    if caption.height > 0 {
        // The agent's own description goes with the request it describes.
        let title = if folded {
            pc.tool_name.clone()
        } else {
            pc.caption()
        };
        let panel = Rect::new(
            caption.x.saturating_sub(1),
            caption.y,
            caption.width + 2,
            caption.height + shown_rows,
        );
        frame.render_widget(Block::new().style(Style::new().bg(t.panel)), panel);
        frame.render_widget(
            Paragraph::new(visible_code(&title)).style(Style::new().fg(t.dim)),
            caption,
        );
    }
    // A command reads as code; the other fields as text.
    let plain = if pc.tool_name == "Bash" { t.key } else { t.fg };
    let shown: Vec<Line> = rows
        .iter()
        .skip(top)
        .take(body.height as usize)
        .map(|(kind, text)| {
            let colour = match kind {
                LineKind::Plain => plain,
                LineKind::Del => t.del,
                LineKind::Add => t.add,
            };
            Line::styled(text.clone(), Style::new().fg(colour))
        })
        .collect();
    frame.render_widget(Paragraph::new(shown), body);
    if folded {
        frame.render_widget(
            Paragraph::new("▸ the request is hidden (v shows it)").style(Style::new().fg(t.dim)),
            more,
        );
    } else if hidden > 0 {
        let s = if hidden == 1 { "" } else { "s" };
        frame.render_widget(
            Paragraph::new(format!("▾ {hidden} more line{s} (j to scroll)"))
                .style(Style::new().fg(t.hi).add_modifier(Modifier::BOLD)),
            more,
        );
    }
    let mut spans = Vec::new();
    // A call aq could not check always shows its request.
    let unchecked = matches!(pc.held, Some(Held::Unchecked(_)));
    let request = (!unchecked).then_some(("v", "request"));
    for (k, label) in [("y", "allow"), ("n", "deny")]
        .into_iter()
        .chain(request)
        .chain([("g", "go to window"), ("c", "copy"), ("b", "/btw")])
    {
        spans.extend(super::keys::cap(k, label, t));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), keys);
}

#[cfg(test)]
mod tests {
    use crate::flag::{Flag, FlagKind};
    use crate::model::{Card, CardKind};
    use crate::permission::{Held, PermissionCard};
    use crate::queue::tests::card;
    use crate::ui::tests::{app, render};

    fn incident() -> Flag {
        Flag {
            kind: FlagKind::SomeoneElse,
            label: "SOMEONE ELSE".into(),
            target: "nodo-labs-uk/socratui PR #5 by Timonsc (outside your org)".into(),
            about: String::new(),
            summary: "Merges Timonsc's PR #5 from his fork into main, where everyone sees it."
                .into(),
            warning: "You requested changes on 17 Nov; no commits since.".into(),
            pending: false,
        }
    }

    fn held_card(held: Held) -> Card {
        card(
            1,
            "/w/socratui",
            CardKind::Permission(PermissionCard {
                tool_name: "Bash".into(),
                tool_input: serde_json::json!({"command": "gh pr merge 5 --squash"}),
                summary: "gh pr merge 5 --squash".into(),
                held: Some(held),
                ..Default::default()
            }),
            10,
        )
    }

    fn shown(held: Held) -> String {
        let mut a = app();
        a.queue.push(held_card(held));
        render(&a, 100, 30)
    }

    #[test]
    fn flagged_someone_else_card() {
        insta::assert_snapshot!(shown(Held::Flagged(incident())));
    }

    #[test]
    fn flagged_high_stakes_card() {
        let flag = Flag {
            kind: FlagKind::HighStakes,
            label: "MAIN BRANCH".into(),
            target: "nodo-labs-uk/aq PR #5 into main".into(),
            about: "Add a play button · 3 files, +40 −12".into(),
            summary: "merges PR #5 into main".into(),
            warning: String::new(),
            pending: false,
        };
        insta::assert_snapshot!(shown(Held::Flagged(flag)));
    }

    #[test]
    fn unchecked_card() {
        insta::assert_snapshot!(shown(Held::Unchecked("gh is not logged in".into())));
    }

    #[test]
    fn a_short_screen_keeps_the_band_to_its_first_row_and_the_conflict() {
        let mut a = app();
        a.queue.push(held_card(Held::Flagged(incident())));
        let text = render(&a, 60, 12);
        assert!(text.contains("▌▌ SOMEONE ELSE"));
        assert!(text.contains("You requested changes"));
        assert!(text.contains("gh pr merge"));
        insta::assert_snapshot!(text);
    }

    #[test]
    fn a_short_screen_keeps_the_unchecked_row() {
        let mut a = app();
        a.queue
            .push(held_card(Held::Unchecked("gh is not logged in".into())));
        let text = render(&a, 60, 12);
        assert!(text.contains("aq could not check this"));
        insta::assert_snapshot!(text);
    }

    #[test]
    fn no_room_still_leaves_the_first_band_row() {
        use super::{BandRow, band_rows};
        let rows = band_rows(&Held::Flagged(incident()), 40, 0);
        assert_eq!(rows.len(), 1);
        assert!(matches!(
            rows[0].0,
            BandRow::Head {
                kind: FlagKind::SomeoneElse,
                ..
            }
        ));
        assert!(rows[0].1.starts_with("▌▌ SOMEONE ELSE"));
        let rows = band_rows(&Held::Unchecked("offline".into()), 40, 0);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].1.starts_with("aq could not check"));
        // A screen so short that the body has one row left.
        let mut a = app();
        a.queue.push(held_card(Held::Flagged(incident())));
        assert!(render(&a, 60, 10).contains("▌▌ SOMEONE ELSE"));
    }

    #[test]
    fn the_band_is_a_tinted_strip_and_the_command_sits_on_a_panel() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        // The dark default and the light theme.
        for theme in [0, 3] {
            let mut a = app();
            a.theme_idx = theme;
            a.queue.push(held_card(Held::Flagged(incident())));
            if let CardKind::Permission(p) = &mut a.queue.current_mut().unwrap().kind {
                p.open = true;
            }
            let t = a.theme().clone();
            let mut hl = crate::highlight::Highlighter::new(&t);
            let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, &a, &mut hl)).unwrap();
            let buf = term.backend().buffer();
            let row = |text: &str| {
                (0..buf.area.height)
                    .find(|&y| {
                        (0..buf.area.width)
                            .map(|x| buf[(x, y)].symbol())
                            .collect::<String>()
                            .contains(text)
                    })
                    .unwrap_or_else(|| panic!("{text} not on screen"))
            };
            let band = row("SOMEONE ELSE");
            let tint = t.tint(t.others);
            assert_ne!(tint, t.bg, "{}", t.name);
            // Across the card's column (two columns in on this screen),
            // past the end of the text.
            assert_eq!(buf[(2, band)].bg, tint, "{}", t.name);
            assert_eq!(buf[(97, band)].bg, tint, "{}", t.name);
            assert_eq!(buf[(1, band)].bg, t.bg, "the margin stays clear");
            assert_eq!(buf[(3, band)].fg, t.others, "{}", t.name);
            let warning = row("You requested changes");
            assert_eq!(buf[(3, warning)].fg, t.del, "{}", t.name);
            assert_eq!(buf[(32, warning)].fg, t.del, "{}", t.name);
            let summary = row("Merges Timonsc");
            assert_eq!(buf[(3, summary)].bg, t.bg, "the summary is off the strip");
            assert_eq!(buf[(3, summary)].fg, t.fg, "{}", t.name);
            let command = row("gh pr merge");
            assert_eq!(buf[(3, row("Bash"))].bg, t.panel, "{}", t.name);
            assert_eq!(buf[(4, command)].bg, t.panel, "{}", t.name);
            assert_eq!(buf[(4, command)].fg, t.key, "{}", t.name);
        }
    }

    #[test]
    fn an_unheld_card_shows_haiku_and_hides_the_command_until_v() {
        let mut a = app();
        a.queue.push(card(
            1,
            "/w/api",
            CardKind::Permission(PermissionCard {
                tool_name: "Bash".into(),
                tool_input: serde_json::json!({"command": "cargo test"}),
                summary: "cargo test".into(),
                gist: crate::permission::Gist::Done("Runs the tests.".into()),
                ..Default::default()
            }),
            10,
        ));
        let screen = render(&a, 80, 24);
        let at = |screen: &str, text: &str| screen.lines().position(|l| l.contains(text)).unwrap();
        assert_eq!(
            at(&screen, "Bash"),
            at(&screen, "Summary: Runs the tests.") + 2,
            "{screen}"
        );
        assert!(!screen.contains("Permission:"), "the bar says what it is");
        // The request is hidden until v shows it under its tool's name.
        assert!(!screen.contains("cargo test"), "{screen}");
        assert!(
            screen.contains("the request is hidden (v shows it)"),
            "{screen}"
        );
        a.update(crate::app::Msg::Key(
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('v')),
            std::time::Instant::now(),
        ));
        let screen = render(&a, 80, 24);
        assert_eq!(
            at(&screen, "cargo test"),
            at(&screen, "Bash") + 1,
            "{screen}"
        );
    }

    #[test]
    fn a_flagged_card_hides_the_command_and_its_description_until_v() {
        let mut a = app();
        a.queue.push(held_card(Held::Flagged(incident())));
        if let CardKind::Permission(p) = &mut a.queue.current_mut().unwrap().kind {
            p.tool_input["description"] = "Merge the pull request".into();
        }
        let screen = render(&a, 80, 24);
        assert!(screen.contains("Merges Timonsc's PR #5"), "{screen}");
        assert!(screen.contains("the request is hidden (v shows it)"));
        assert!(!screen.contains("gh pr merge"), "{screen}");
        assert!(!screen.contains("Merge the pull request"), "{screen}");
        a.update(crate::app::Msg::Key(
            crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Char('v')),
            std::time::Instant::now(),
        ));
        let screen = render(&a, 80, 24);
        assert!(screen.contains("gh pr merge 5 --squash"), "{screen}");
        assert!(screen.contains("Bash · Merge the pull request"), "{screen}");
    }

    #[test]
    fn a_pending_band_says_haiku_is_checking() {
        let flag = Flag {
            summary: String::new(),
            pending: true,
            ..incident()
        };
        insta::assert_snapshot!(shown(Held::Flagged(flag)));
    }

    #[test]
    fn a_long_band_keeps_its_first_row_and_the_conflict() {
        let long = "word ".repeat(150);
        let flag = Flag {
            summary: long,
            ..incident()
        };
        let text = shown(Held::Flagged(flag));
        assert!(text.contains("▌▌ SOMEONE ELSE"));
        assert!(text.contains("You requested changes"));
        assert!(text.contains('…'));
        insta::assert_snapshot!(text);
    }
}
