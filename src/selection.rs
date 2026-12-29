//! What a mouse selection copies. The screen wraps a message to its width
//! and draws it with margins, bullets and borders, which come along when its
//! rows are copied and break the text where it is pasted. So the selected
//! rows are looked up in the message they show, and copied from there. Pure:
//! no I/O.

use crate::question::{inline, shape, table_line};
use crate::transcript::Said;

/// A message as it is copied, and its characters that also show on screen.
struct Source {
    lines: Vec<String>,
    /// Each such character, with its line and its byte offset there.
    shown: Vec<(char, usize, usize)>,
}

/// A character the screen may add, drop or draw another way: a space, a
/// border or a Markdown mark.
fn is_mark(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{2500}'..='\u{259f}') || "*#`->|\\•●⏺❯⎿▸".contains(c)
}

impl Source {
    fn new(said: &Said) -> Source {
        let lines = match said {
            Said::Claude(text) => as_read(text),
            Said::User(text) | Said::Tool(text) => text.lines().map(str::to_string).collect(),
        };
        let shown = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !is_table_rule(line))
            .flat_map(|(n, line)| line.char_indices().map(move |(at, c)| (c, n, at)))
            .filter(|&(c, _, _)| !is_mark(c))
            .collect();
        Source { lines, shown }
    }

    /// The part of the message whose characters are `wanted`, in order.
    fn find(&self, wanted: &[char], from_margin: bool) -> Option<String> {
        let first = self
            .shown
            .windows(wanted.len())
            .rposition(|w| w.iter().zip(wanted).all(|((c, _, _), want)| c == want))?;
        let (_, top, mut start) = self.shown[first];
        let (last, bottom, at) = self.shown[first + wanted.len() - 1];
        let mut end = at + last.len_utf8();
        // A line's own marks and indent come with it when the selection
        // took them in; a table's row is only a row with its borders.
        let line = &self.lines[top];
        if (from_margin || table_line(line).is_some()) && line[..start].chars().all(is_mark) {
            start = 0;
        }
        let line = &self.lines[bottom];
        if line[end..].chars().all(is_mark) {
            end = line.trim_end().len();
        }
        if top == bottom {
            return Some(line[start..end].to_string());
        }
        let mut out = vec![&self.lines[top][start..]];
        out.extend(self.lines[top + 1..bottom].iter().map(String::as_str));
        out.push(&line[..end]);
        Some(out.join("\n"))
    }

    /// The whole lines whose characters are `wanted` in any order: a table
    /// cell wrapped on screen has the next cells between its rows.
    fn find_lines(&self, wanted: &[char]) -> Option<String> {
        let sorted = |chars: &mut Vec<char>| chars.sort_unstable();
        let mut want = wanted.to_vec();
        sorted(&mut want);
        let starts = (0..self.shown.len()).filter(|&i| i == 0 || self.line(i) != self.line(i - 1));
        for from in starts {
            let to = from + wanted.len();
            if to > self.shown.len() {
                break;
            }
            if to < self.shown.len() && self.line(to) == self.line(to - 1) {
                continue;
            }
            let mut here: Vec<char> = self.shown[from..to].iter().map(|s| s.0).collect();
            sorted(&mut here);
            if here == want {
                return Some(self.lines[self.line(from)..=self.line(to - 1)].join("\n"));
            }
        }
        None
    }

    fn line(&self, i: usize) -> usize {
        self.shown[i].1
    }
}

/// A reply's lines without the marks that only style it: code fences, `#`,
/// `**` and backticks. Code and tables stay as written.
fn as_read(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let shaped = shape(line).filter(|_| !in_code && table_line(line).is_none());
        let Some((indent, mark, body, kind)) = shaped else {
            lines.push(line.to_string());
            continue;
        };
        let mark = match mark {
            "" => "",
            "│ " => "> ",
            _ => "- ",
        };
        let plain: String = inline(body, kind).into_iter().map(|(_, c)| c).collect();
        lines.push(format!("{}{mark}{plain}", " ".repeat(indent)));
    }
    lines
}

/// Whether `line` is the rule under a table's header, which is drawn.
fn is_table_rule(line: &str) -> bool {
    table_line(line).is_some_and(|cells| crate::question::is_table_rule(&cells))
}

/// The part of `messages` that `rows`, selected on screen, show; the latest
/// one, if several do. `None` when no single message holds them all, or for
/// one row, which nothing has wrapped.
pub fn as_written(rows: &str, messages: &[Said]) -> Option<String> {
    if !rows.trim().contains('\n') {
        return None;
    }
    let wanted: Vec<char> = rows.chars().filter(|&c| !is_mark(c)).collect();
    if wanted.is_empty() {
        return None;
    }
    let first_row = rows.lines().find(|l| !l.trim().is_empty())?;
    let from_margin = first_row.starts_with(is_mark);
    let table = rows.contains('│');
    messages.iter().rev().find_map(|said| {
        let source = Source::new(said);
        source
            .find(&wanted, from_margin)
            .or_else(|| table.then(|| source.find_lines(&wanted)).flatten())
    })
}

#[cfg(test)]
mod tests {
    use super::as_written;
    use crate::question::markdown_rows;
    use crate::transcript::Said;
    use crate::ui::empty::conversation_rows;

    const MESSAGE: &str = "Send **this** to the `ops` channel, once you have read it through:\n\n\
        ```text\nhey hey, a few things for when you're back from the break:\n\n\
        - can you approve these two? https://example.com/pull/21 and https://example.com/pull/22\n  \
        - nested: x -> y\n```\n\n\
        ## Costs\n\n| Plan | What you get for it |\n|---|---|\n| Plus | one seat and a long list of extras |\n\
        | Team | two seats |\n\n- first point that is long enough to wrap\n- second\n\nShall I?";

    /// The rows of `MESSAGE` as a card `width` wide draws them.
    fn drawn(width: usize) -> Vec<String> {
        markdown_rows(MESSAGE, width)
            .iter()
            .map(|r| r.iter().map(|(_, t)| t.as_str()).collect())
            .collect()
    }

    /// The rows from the one holding `from` to the one holding `to`.
    fn picked(rows: &[String], from: &str, to: &str) -> String {
        let a = rows.iter().position(|r| r.contains(from)).unwrap();
        let b = rows.iter().rposition(|r| r.contains(to)).unwrap();
        rows[a..=b].join("\n")
    }

    fn copied(rows: &str) -> Option<String> {
        as_written(rows, &[Said::Claude(MESSAGE.into())])
    }

    #[test]
    fn a_wrapped_code_block_is_copied_as_written() {
        let rows = drawn(30);
        assert_eq!(
            copied(&picked(&rows, "hey hey", "nested")).unwrap(),
            "hey hey, a few things for when you're back from the break:\n\n\
             - can you approve these two? https://example.com/pull/21 and https://example.com/pull/22\n  \
             - nested: x -> y"
        );
    }

    #[test]
    fn a_wrapped_paragraph_is_one_line_without_its_marks() {
        let rows = drawn(30);
        assert_eq!(
            copied(&picked(&rows, "Send", "through")).unwrap(),
            "Send this to the ops channel, once you have read it through:"
        );
        // From inside one row to inside another.
        assert_eq!(
            copied("the ops\nchannel, once").unwrap(),
            "the ops channel, once"
        );
    }

    #[test]
    fn a_bullet_keeps_its_mark_only_when_it_was_selected() {
        let rows = drawn(20);
        let both = picked(&rows, "first point", "second");
        assert!(both.starts_with('•'));
        let written = "first point that is long enough to wrap\n- second";
        assert_eq!(copied(&both).unwrap(), format!("- {written}"));
        assert_eq!(copied(both.trim_start_matches("• ")).unwrap(), written);
    }

    #[test]
    fn a_table_with_wrapped_cells_is_copied_as_markdown() {
        let table = "| Plan | What you get for it |\n|---|---|\n\
                     | Plus | one seat and a long list of extras |\n| Team | two seats |";
        for width in [24, 80] {
            let rows = drawn(width);
            assert_eq!(copied(&picked(&rows, "Plan", "Team")).unwrap(), table);
        }
    }

    #[test]
    fn the_conversation_is_copied_without_its_margin() {
        let said = [
            Said::User("fix **it** and then tell me what you changed".into()),
            Said::Claude(MESSAGE.into()),
        ];
        let rows: Vec<String> = conversation_rows(&said, 26)
            .iter()
            .map(|(_, r)| r.iter().map(|(_, t)| t.as_str()).collect())
            .collect();
        let copy = |from, to| as_written(&picked(&rows, from, to), &said);
        assert_eq!(
            copy("Send", "through").unwrap(),
            "Send this to the ops channel, once you have read it through:"
        );
        // A prompt is drawn as typed, so it is copied as typed.
        assert_eq!(
            copy("fix", "changed").unwrap(),
            "fix **it** and then tell me what you changed"
        );
        // Over two messages, no single one has it all.
        assert_eq!(copy("fix", "through"), None);
    }

    #[test]
    fn a_choice_cards_question_and_options_are_copied_unwrapped() {
        let choice = |label: &str, description: &str| crate::choice::Choice {
            label: label.into(),
            description: description.into(),
        };
        for multi in [false, true] {
            let question = "Which **way** should the export of the old records go, given that they \
                            are spread over two servers?";
            let long = "Slower, but every record is checked against the one it replaces before \
                        it is written";
            let mut a = crate::ui::tests::app();
            a.queue.push(crate::queue::tests::card(
                1,
                "/w/api",
                crate::model::CardKind::Choice(crate::choice::ChoiceCard {
                    req_id: 1,
                    input: serde_json::Value::Null,
                    questions: vec![crate::choice::ChoiceQuestion {
                        question: question.into(),
                        header: "Export".into(),
                        options: vec![choice("All at once", ""), choice("In batches", long)],
                        multi,
                    }],
                    answers: Vec::new(),
                    cursor: 1,
                    ticked: [1].into(),
                    flag: Default::default(),
                }),
                0,
            ));
            let screen = crate::ui::tests::render(&a, 60, 30);
            let rows: Vec<String> = screen
                .lines()
                .map(|l| l.trim_matches('"').trim_end().to_string())
                .collect();
            let (messages, _) = a.selected_from();
            let copy = |from, to| as_written(&picked(&rows, from, to), &messages);
            assert_eq!(copy("Which", "servers?").unwrap(), question);
            assert_eq!(copy("Slower", "written").unwrap(), long);
            let (hint, off, on) = if multi {
                (format!("{}\n", crate::choice::TICK_HINT), "[ ] ", "[x] ")
            } else {
                (String::new(), "", "")
            };
            assert_eq!(
                copy("Which", "written").unwrap(),
                format!("{question}\n{hint}\n1  {off}All at once\n2  {on}In batches\n{long}")
            );
        }
    }

    #[test]
    fn what_no_message_says_is_left_as_the_screen_shows_it() {
        assert_eq!(copied("some other\ntext"), None);
        assert_eq!(copied("Send this"), None);
        assert_eq!(copied("  \n──\n"), None);
    }
}
