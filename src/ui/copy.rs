//! The list `c` opens when a card has more than one link or code.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::workspace::{list_box, row, shown};
use crate::copy::CopyPick;
use crate::theme::Theme;

pub fn render(frame: &mut Frame, area: Rect, pick: &CopyPick, t: &Theme) {
    let picked = Style::new().fg(t.bg).bg(t.acc).add_modifier(Modifier::BOLD);
    let rows = pick
        .texts
        .iter()
        .zip(&pick.ticked)
        .enumerate()
        .map(|(i, (text, on))| {
            let mut lines = text.lines();
            let first = lines.next().unwrap_or_default();
            let more = match lines.count() {
                0 => String::new(),
                1 => "  (+1 line)".into(),
                n => format!("  (+{n} lines)"),
            };
            let tick = if *on { "[x]" } else { "[ ]" };
            row(
                format!(" {tick} {}{more} ", shown(first.trim())),
                i == pick.cursor,
                picked,
                t,
            )
        })
        .collect();
    list_box(
        frame,
        area,
        "Copy: what is ticked is copied",
        rows,
        &[
            ("Space", "tick"),
            ("a", "all/none"),
            ("Enter", "only this"),
            ("!", "to the shell"),
        ],
        t,
    );
}

#[cfg(test)]
mod tests {
    use crate::app::Overlay;
    use crate::copy::CopyPick;
    use crate::ui::tests::{app, render};

    #[test]
    fn the_copy_list_ticks_each_text_and_counts_the_lines_of_a_block() {
        let mut a = app();
        a.overlay = Some(Overlay::Copy(CopyPick {
            texts: vec![
                "https://github.com/login/device".into(),
                "AB12-CD34".into(),
                "cargo build\ncargo test".into(),
            ],
            ticked: vec![true, false, true],
            cursor: 2,
            project: ("/w/api".into(), "api".into()),
        }));
        let text = render(&a, 80, 20);
        assert!(text.contains("[ ] AB12-CD34"), "{text}");
        insta::assert_snapshot!(text);
    }
}
