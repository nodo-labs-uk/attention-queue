pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod pi;
pub mod procs;
pub mod registry;
pub mod tmux;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::model::{AgentId, AgentKind, Checkout};

pub use claude::{ClaudeProc, parse_agents_json};
pub use procs::is_ancestor;
pub use tmux::{Pane, TmuxConn, parse_list_panes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentStatus {
    Busy,
    Idle,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub id: AgentId,
    /// Which coding agent runs in it.
    pub kind: AgentKind,
    pub session: String,
    /// The workspace aq opened its window for (`@aq-group`), or empty.
    pub group: String,
    pub window_index: u32,
    pub window_name: String,
    pub cwd: PathBuf,
    pub checkout: Option<Checkout>,
    pub session_id: String,
    pub status: AgentStatus,
    pub waiting: bool,
    /// Claude Code's input box, read from the screen of a waiting agent.
    pub input: InputBox,
    /// The permission mode its footer shows ("auto", "plan"...), if seen.
    pub permission_mode: Option<&'static str>,
    /// What Claude Code suggests sending next, read with `input`.
    pub suggestion: Option<String>,
    /// When it was last sent a prompt, from its transcript.
    pub last_prompt: Option<String>,
    /// A menu of Claude Code's own on its screen, waiting for a pick.
    pub menu: Option<ScreenMenu>,
    /// Its screen asks you to log in.
    pub login: Option<crate::login::LoginAsk>,
}

impl Agent {
    /// The row of tabs it goes in: its workspace, else its tmux session.
    pub fn row(&self) -> &str {
        if self.group.is_empty() {
            &self.session
        } else {
            &self.group
        }
    }
}

/// A menu Claude Code draws in its pane and waits on, such as whether to
/// trust a folder. It is answered by moving the cursor and pressing Enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenMenu {
    /// The lines above the options, saying what is asked.
    pub question: Vec<String>,
    /// The options as drawn, numbers and all.
    pub options: Vec<String>,
    /// The option the cursor is on.
    pub cursor: usize,
}

/// How many lines above its options a menu's question may take.
const MENU_QUESTION_ROWS: usize = 8;

/// The menu on a plain screen, if one is waiting: a `❯` line that is not
/// the input box, on a screen with no input box (a menu takes its place),
/// with at least one more option lined up with it.
pub fn read_menu(screen: &str) -> Option<ScreenMenu> {
    let rows: Vec<&str> = screen.lines().map(unboxed).collect();
    if input_row(&rows).is_some() {
        return None;
    }
    menu_at(&rows, CLAUDE_MARK)
}

/// The mark Claude Code draws before its input box and a menu's cursor.
const CLAUDE_MARK: char = '❯';
/// The mark Codex draws in the same places.
const CODEX_MARK: char = '›';

/// The menu on the plain screen of a session of `kind`, if one is waiting.
pub fn read_menu_of(kind: AgentKind, screen: &str) -> Option<ScreenMenu> {
    match kind {
        AgentKind::Claude => read_menu(screen),
        AgentKind::Codex => codex_menu(&screen.lines().map(unboxed).collect::<Vec<_>>()),
        // Not known well enough to answer for you; pi draws no menus of
        // its own.
        AgentKind::Antigravity | AgentKind::Pi => None,
    }
}

/// Codex's menu on `rows`. It has no rule over its input box to tell the
/// two apart, but numbers every option of a menu, and a prompt's second
/// line is seldom a numbered one.
fn codex_menu(rows: &[&str]) -> Option<ScreenMenu> {
    let numbered = |option: &String| {
        let digits = option.chars().take_while(char::is_ascii_digit).count();
        digits > 0 && option[digits..].starts_with(". ")
    };
    menu_at(rows, CODEX_MARK).filter(|m| m.options.iter().all(numbered))
}

/// The menu whose cursor, drawn as `mark`, is the last on `rows`.
fn menu_at(rows: &[&str], mark: char) -> Option<ScreenMenu> {
    let p = rows
        .iter()
        .rposition(|r| r.trim_start().starts_with(mark))?;
    let indent = |r: &str| r.chars().take_while(|c| *c == ' ').count();
    // The option text starts two columns after the cursor mark.
    let col = indent(rows[p]) + 2;
    let is_option = |r: &str| !r.trim().is_empty() && indent(r) == col;
    let is_detail = |r: &str| !r.trim().is_empty() && indent(r) > col;
    let mut first = p;
    while first > 0 && (is_option(rows[first - 1]) || is_detail(rows[first - 1])) {
        first -= 1;
    }
    let mut last = p;
    while last + 1 < rows.len() && (is_option(rows[last + 1]) || is_detail(rows[last + 1])) {
        last += 1;
    }
    let mut options = Vec::new();
    let mut cursor = 0;
    for (i, row) in rows.iter().enumerate().take(last + 1).skip(first) {
        if i == p {
            cursor = options.len();
            options.push(row.trim_start().trim_start_matches(mark).trim().to_string());
        } else if is_option(row) {
            options.push(row.trim().to_string());
        }
    }
    if options.len() < 2 {
        return None;
    }
    let mut question: Vec<String> = rows[..first]
        .iter()
        .rev()
        .take_while(|r| !is_rule(r) && !is_box_edge(r))
        .map(|r| r.trim())
        .filter(|r| !r.is_empty())
        .take(MENU_QUESTION_ROWS)
        .map(str::to_string)
        .collect();
    question.reverse();
    Some(ScreenMenu {
        question,
        options,
        cursor,
    })
}

/// The top or bottom edge of a box drawn round a dialog.
fn is_box_edge(row: &str) -> bool {
    let r = row.trim();
    r.starts_with(['╭', '╰']) && r.chars().all(|c| "─╭╮╰╯".contains(c))
}

/// `row` without the side borders of a box drawn round a dialog.
fn unboxed(row: &str) -> &str {
    let row = row.trim_end();
    let row = row.strip_suffix('│').unwrap_or(row).trim_end();
    match row.trim_start().strip_prefix('│') {
        Some(inside) => inside.strip_prefix(' ').unwrap_or(inside),
        None => row,
    }
}

/// Claude Code's input box as last read from the agent's screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum InputBox {
    /// Not on screen (a turn or a menu is showing), or the screen was not read.
    #[default]
    Unseen,
    /// On screen and empty: text pasted now becomes the whole message.
    Empty,
    /// Holding text typed and not sent.
    Holding(String),
}

/// Whether `line` is one of the rules around Claude Code's input box. The
/// rule above the box of a named session has the name near its right end:
/// `───── name ─`.
pub(crate) fn is_rule(line: &str) -> bool {
    let l = line.trim();
    let named = l.starts_with("───") && l.ends_with('─');
    !l.is_empty() && (named || l.chars().all(|c| c == '─'))
}

/// Whether `line` starts a broadcast from `wall` or `shutdown`, written
/// over whatever was on screen.
pub fn is_broadcast(line: &str) -> bool {
    line.starts_with("Broadcast message from ")
}

/// The row of Claude Code's input box on a plain screen: the last `❯` line
/// with a rule right above it. Menus use `❯` too, but with no rule above.
pub fn input_row(lines: &[&str]) -> Option<usize> {
    let p = lines.iter().rposition(|l| l.starts_with('❯'))?;
    (p > 0 && is_rule(lines[p - 1])).then_some(p)
}

/// Reads the input box from a screen captured with its colours
/// (`capture-pane -e`). Typed text is drawn in the default colour; a dimmed
/// or coloured suggestion in an empty box does not count as typed.
pub fn read_input_box(screen: &str) -> InputBox {
    let styled: Vec<&str> = screen.lines().collect();
    let plain: Vec<String> = styled.iter().map(|l| strip_escapes(l)).collect();
    let rows: Vec<&str> = plain.iter().map(String::as_str).collect();
    let Some(p) = input_row(&rows) else {
        return InputBox::Unseen;
    };
    let mut text = typed_after_prompt(styled[p], CLAUDE_MARK);
    // A broadcast from `wall` can be written over the rule that closes the
    // box: it and what follows are not typed.
    for row in rows[p + 1..]
        .iter()
        .take_while(|r| !is_rule(r) && !is_broadcast(r))
    {
        text.push('\n');
        text.push_str(row);
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        InputBox::Empty
    } else {
        InputBox::Holding(text)
    }
}

/// The input box of a session of `kind`, from its screen captured with its
/// colours.
pub fn read_input_box_of(kind: AgentKind, screen: &str) -> InputBox {
    match kind {
        AgentKind::Claude => read_input_box(screen),
        AgentKind::Codex => codex_input_box(screen),
        // Unseen: a message is sent once its own hooks say its turn ended.
        AgentKind::Antigravity | AgentKind::Pi => InputBox::Unseen,
    }
}

/// Codex's input box: the last line it marks, when that is not a menu's
/// cursor, and the lines under it up to the first empty one. What it
/// suggests typing is dimmed, and does not count as typed.
fn codex_input_box(screen: &str) -> InputBox {
    let styled: Vec<&str> = screen.lines().collect();
    let plain: Vec<String> = styled.iter().map(|l| strip_escapes(l)).collect();
    let rows: Vec<&str> = plain.iter().map(String::as_str).collect();
    if codex_menu(&rows).is_some() {
        return InputBox::Unseen;
    }
    let Some(p) = rows.iter().rposition(|r| r.starts_with(CODEX_MARK)) else {
        return InputBox::Unseen;
    };
    let mut text = typed_after_prompt(styled[p], CODEX_MARK);
    for row in rows[p + 1..]
        .iter()
        .take_while(|r| !r.trim().is_empty() && !is_broadcast(r))
    {
        text.push('\n');
        text.push_str(row.trim());
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        InputBox::Empty
    } else {
        InputBox::Holding(text)
    }
}

/// What Claude Code suggests you send next: the dimmed text in an empty
/// input box. A fresh session's `Try "..."` hint and the note under queued
/// messages are not suggestions.
pub fn read_suggestion(screen: &str) -> Option<String> {
    if read_input_box(screen) != InputBox::Empty {
        return None;
    }
    let plain: Vec<String> = screen.lines().map(strip_escapes).collect();
    let rows: Vec<&str> = plain.iter().map(String::as_str).collect();
    let line = rows[input_row(&rows)?];
    let text = line
        .split_once('❯')?
        .1
        .replace('\u{a0}', " ")
        .trim()
        .to_string();
    let hint = ["Try \"", "Press up to edit", "Once fixed, send a message"]
        .iter()
        .any(|h| text.starts_with(h));
    (!text.is_empty() && !hint).then_some(text)
}

/// A screen read with its colours, as a plain read gives it: no escapes,
/// and no spaces at the ends of lines.
pub fn plain_screen(styled: &str) -> String {
    styled
        .lines()
        .map(|l| strip_escapes(l).trim_end().to_string() + "\n")
        .collect()
}

/// `line` without its colour escapes and hyperlinks.
pub(crate) fn strip_escapes(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // ESC [ params final-byte: colours and the like.
            Some('[') => {
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            // ESC ] ... BEL or ESC \: a hyperlink's target.
            Some(']') => {
                while let Some(d) = chars.next() {
                    if d == '\x07' {
                        break;
                    }
                    if d == '\x1b' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The text after `mark` on a styled line that is drawn in the default
/// colour and not dimmed. The cursor on the first letter of a dimmed
/// suggestion is drawn over it undimmed: that letter is not typed.
fn typed_after_prompt(line: &str, mark: char) -> String {
    let (mut dim, mut coloured, mut inverse, mut seen) = (false, false, false, false);
    let mut out = String::new();
    let (mut under_cursor, mut dimmed_after) = (String::new(), false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            let mut seq = String::new();
            for d in chars.by_ref() {
                if d.is_ascii_alphabetic() {
                    if d == 'm' {
                        apply_sgr(&seq, &mut dim, &mut coloured, &mut inverse);
                    }
                    break;
                }
                seq.push(d);
            }
        } else if !seen {
            seen = c == mark;
        } else if !dim && !coloured {
            if inverse {
                under_cursor.push(c);
            }
            out.push(if c == '\u{a0}' { ' ' } else { c });
        } else if dim && !under_cursor.is_empty() {
            dimmed_after = true;
        }
    }
    if dimmed_after && out.trim() == under_cursor {
        return String::new();
    }
    out
}

/// Updates the dim, foreground-colour and inverse state from one SGR sequence (`[1;2m` without the m).
fn apply_sgr(seq: &str, dim: &mut bool, coloured: &mut bool, inverse: &mut bool) {
    let params: Vec<&str> = seq.trim_start_matches('[').split(';').collect();
    let mut i = 0;
    while i < params.len() {
        match params[i].parse::<u16>().unwrap_or(0) {
            0 => (*dim, *coloured, *inverse) = (false, false, false),
            7 => *inverse = true,
            27 => *inverse = false,
            2 => *dim = true,
            22 => *dim = false,
            30..=37 | 90..=97 => *coloured = true,
            39 => *coloured = false,
            // 38;5;n or 38;2;r;g;b; 48 (background) and 58 (underline)
            // take the same numbers after them.
            n @ (38 | 48 | 58) => {
                if n == 38 {
                    *coloured = true;
                }
                i += if params.get(i + 1) == Some(&"2") {
                    4
                } else {
                    2
                };
            }
            _ => {}
        }
        i += 1;
    }
}

pub trait AgentConn: Send + Sync {
    fn list(&self) -> Result<Vec<Agent>>;
    fn send_text(&self, agent: &AgentId, text: &str) -> Result<()>;
    fn is_alive(&self, agent: &AgentId) -> bool;
}

/// Runs `cmd` with `input` on stdin and returns its status, stdout and
/// stderr; past `timeout` it is killed and this is an error.
pub fn run_for(
    cmd: Command,
    input: &str,
    timeout: Duration,
) -> Result<(ExitStatus, String, String)> {
    crate::llm::run_child(cmd, input, timeout, &crate::llm::Children::default())
}

/// How long a folder's checkout is trusted before git is asked again.
pub const CHECKOUT_TTL: Duration = Duration::from_secs(30);

/// Folders' checkouts as git last gave them, so a poll or a hook does not
/// cost a git call each time.
#[derive(Debug, Default)]
pub struct Checkouts(HashMap<PathBuf, (Option<Checkout>, Instant)>);

impl Checkouts {
    pub fn of(&mut self, dir: &Path) -> Option<Checkout> {
        self.of_at(dir, Instant::now())
    }

    pub fn of_at(&mut self, dir: &Path, now: Instant) -> Option<Checkout> {
        if let Some((c, at)) = self.0.get(dir)
            && now.saturating_duration_since(*at) < CHECKOUT_TTL
        {
            return c.clone();
        }
        let c = checkout_of(dir);
        self.0.insert(dir.to_path_buf(), (c.clone(), now));
        c
    }
}

/// Worktree root containing `dir`, if it is inside a git checkout.
pub fn checkout_of(dir: &Path) -> Option<Checkout> {
    let out = crate::git::git_in(dir)
        .ok()?
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let top = String::from_utf8(out.stdout).ok()?;
    Some(Checkout::new(top.trim_end_matches('\n')))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRUST: &str = "\
────────────────────────────────────────
 Accessing workspace:

 /home/saman/devel/autobiografia

 Quick safety check: Is this a project you created or one you trust?
 Claude Code'll be able to read, edit, and execute files here.

 Security guide

 ❯ No, exit
   Yes, I trust this folder

 Enter to confirm · Esc to cancel
";

    #[test]
    fn the_trust_menu_is_read_with_its_question_and_cursor() {
        let menu = read_menu(TRUST).unwrap();
        assert_eq!(menu.options, ["No, exit", "Yes, I trust this folder"]);
        assert_eq!(menu.cursor, 0);
        assert_eq!(menu.question[0], "Accessing workspace:");
        assert_eq!(menu.question[1], "/home/saman/devel/autobiografia");
        assert_eq!(menu.question.last().unwrap(), "Security guide");
    }

    #[test]
    fn a_boxed_numbered_menu_skips_option_details() {
        let screen = "\
╭──────────────────────────────╮
│ New MCP server found in .mcp.json: db │
│                              │
│   1. Use this server         │
│ ❯ 2. Use all servers         │
│      in this project         │
│   3. Do not use it           │
╰──────────────────────────────╯
";
        let menu = read_menu(screen).unwrap();
        assert_eq!(
            menu.options,
            [
                "1. Use this server",
                "2. Use all servers",
                "3. Do not use it"
            ]
        );
        assert_eq!(menu.cursor, 1);
        assert_eq!(menu.question, ["New MCP server found in .mcp.json: db"]);
    }

    #[test]
    fn no_menu_while_the_input_box_shows_or_with_one_option() {
        let prompt = "❯ an old prompt\n  more of it\n────\n❯ \n────\n";
        assert_eq!(read_menu(prompt), None);
        assert_eq!(read_menu("Something\n ❯ Only one\n\n"), None);
        assert_eq!(read_menu(""), None);
    }

    #[test]
    fn pane_identity_includes_claude_pid() {
        let a = AgentId {
            pane: "%1".into(),
            pid: 10,
        };
        let b = AgentId {
            pane: "%1".into(),
            pid: 11,
        };
        assert_ne!(a, b);
        assert_eq!(
            a,
            AgentId {
                pane: "%1".into(),
                pid: 10
            }
        );
    }

    #[test]
    fn checkout_of_repo_and_non_repo() {
        let here = checkout_of(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(here.0.is_absolute());
        let tmp = tempfile::tempdir().unwrap();
        assert!(checkout_of(tmp.path()).is_none());
    }
}

#[cfg(test)]
mod input_box_tests {
    use super::*;

    const RULE: &str = "\x1b[2m──────────\x1b[0m";

    fn screen(prompt_line: &str) -> String {
        format!("● Done.\n{RULE}\n{prompt_line}\n{RULE}\n  ctx:11% Opus\n")
    }

    #[test]
    fn a_screen_read_with_colours_reads_as_plain_text() {
        // As tmux 3.4 captures a hyperlink, a colour and a coloured space.
        let styled = "\x1b]8;;http://ex.test/a\x1b\\link\x1b]8;;\x1b\\ \x1b[31mred\x1b[39m plain\x1b[44m  \x1b[49m\n⏵⏵ auto\n";
        assert_eq!(plain_screen(styled), "link red plain\n⏵⏵ auto\n");
    }

    #[test]
    fn a_broadcast_over_the_box_is_not_typed() {
        let wall = format!(
            "● Done.\n{RULE}\n❯ fix it\nBroadcast message from root@host (Fri 11:00):──────\n  ctx:9% Opus\nThe system will reboot!\n\n"
        );
        assert_eq!(read_input_box(&wall), InputBox::Holding("fix it".into()));
        let empty = wall.replace("❯ fix it", "❯ ");
        assert_eq!(read_input_box(&empty), InputBox::Empty);
    }

    #[test]
    fn claudes_suggestion_is_read_but_not_its_placeholders() {
        let suggestion = |line: &str| read_suggestion(&screen(line));
        assert_eq!(
            suggestion("\x1b[39m❯\u{a0}\x1b[2mcommit this\x1b[0m"),
            Some("commit this".into())
        );
        assert_eq!(
            suggestion("\x1b[39m❯\u{a0}\x1b[38;5;246mrun the tests\x1b[39m"),
            Some("run the tests".into())
        );
        // A fresh session's hint, and the note under queued messages.
        assert_eq!(
            suggestion("\x1b[39m❯\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m"),
            None
        );
        assert_eq!(
            suggestion("\x1b[39m❯\u{a0}\x1b[2mPress up to edit queued messages\x1b[0m"),
            None
        );
        // Typed text is yours, not a suggestion; an empty box has none.
        assert_eq!(suggestion("\x1b[39m❯\u{a0}go ahead"), None);
        assert_eq!(suggestion("\x1b[39m❯\u{a0}"), None);
        assert_eq!(read_suggestion("Allow this?\n❯ 1. Yes"), None, "a menu");
    }

    #[test]
    fn a_named_sessions_rule_has_its_name_in_it() {
        let rule = "─".repeat(60);
        let named = format!("{rule} fix-group-rename-identifier ─");
        let box_of =
            |text: &str| format!("● Done.\n\n{named}\n\x1b[39m❯\u{a0}{text}\n{rule}\n  status\n");
        assert_eq!(read_input_box(&box_of("")), InputBox::Empty);
        assert_eq!(
            read_input_box(&box_of("my draft")),
            InputBox::Holding("my draft".into())
        );
        // Text that only starts or ends like a rule is not one.
        for not_a_rule in ["─── heading", "- a ─", "── x ─"] {
            let screen = format!("{not_a_rule}\n❯ 1. Yes\n  2. No\n");
            assert_eq!(read_input_box(&screen), InputBox::Unseen, "{not_a_rule}");
        }
    }

    #[test]
    fn empty_typed_and_suggested_prompts() {
        assert_eq!(read_input_box(&screen("\x1b[39m❯\u{a0}")), InputBox::Empty);
        assert_eq!(
            read_input_box(&screen("\x1b[39m❯\u{a0}go ahead and add those")),
            InputBox::Holding("go ahead and add those".into())
        );
        // A dimmed or grey suggestion is not typed text.
        assert_eq!(
            read_input_box(&screen(
                "\x1b[39m❯\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[22m"
            )),
            InputBox::Empty
        );
        assert_eq!(
            read_input_box(&screen(
                "\x1b[39m❯\u{a0}\x1b[38;5;246mrun the tests\x1b[39m"
            )),
            InputBox::Empty
        );
        assert_eq!(
            read_input_box(&screen(
                "\x1b[39m❯\u{a0}\x1b[38;2;153;153;153mrun the tests\x1b[39m"
            )),
            InputBox::Empty
        );
        // The cursor sits on the first letter of what is suggested, or on
        // the last one typed.
        let hint = screen("\x1b[39m❯\u{a0}\x1b[7mO\x1b[0;2mnce fixed, send a message\x1b[0m");
        assert_eq!(read_input_box(&hint), InputBox::Empty);
        assert_eq!(read_suggestion(&hint), None);
        assert_eq!(
            read_input_box(&screen("\x1b[39m❯\u{a0}\x1b[7mO\x1b[0m")),
            InputBox::Holding("O".into())
        );
        assert_eq!(
            read_input_box(&screen("\x1b[39m❯\u{a0}ye\x1b[7ms\x1b[0;2m please\x1b[0m")),
            InputBox::Holding("yes".into())
        );
        // A background colour's numbers are not read as dim (2) or a colour.
        for bg in ["48;5;2", "48;2;2;30;30", "58;5;2"] {
            assert_eq!(
                read_input_box(&screen(&format!("\x1b[39m\x1b[{bg}m❯\u{a0}my draft"))),
                InputBox::Holding("my draft".into()),
                "{bg}"
            );
        }
    }

    #[test]
    fn a_menu_or_a_turn_is_no_input_box() {
        assert_eq!(
            read_input_box("Allow this?\n❯ 1. Yes\n  2. No\n"),
            InputBox::Unseen
        );
        assert_eq!(read_input_box("✻ Working… (12s)\n"), InputBox::Unseen);
    }

    /// Codex's screen, as tmux captures it with colours: an old prompt,
    /// its answer, then the input box drawn as `prompt_line`.
    fn codex_screen(prompt_line: &str) -> String {
        format!(
            "\x1b[1m›\x1b[0m an old prompt\n\n• Done.\n\n{prompt_line}\n\n  \x1b[38;2;171;223;167m/w/api\x1b[39m \x1b[38;5;2mVim: Insert\x1b[39m\n"
        )
    }

    #[test]
    fn codexs_input_box_is_its_last_marked_line() {
        let box_of = |line: &str| read_input_box_of(AgentKind::Codex, &codex_screen(line));
        // What it suggests typing is dimmed, and is not typed.
        assert_eq!(
            box_of("\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m"),
            InputBox::Empty
        );
        assert_eq!(
            box_of("\x1b[1m›\x1b[0m fix the bug in a.txt"),
            InputBox::Holding("fix the bug in a.txt".into())
        );
        assert_eq!(
            box_of("\x1b[1m›\x1b[0m a long message that\n  goes on a second line"),
            InputBox::Holding("a long message that\ngoes on a second line".into())
        );
        assert_eq!(
            read_input_box_of(AgentKind::Codex, "• Working (3s • esc to interrupt)\n"),
            InputBox::Unseen
        );
        // Claude Code's box is not looked for on Codex's screen, nor the
        // other way round.
        assert_eq!(
            read_input_box_of(AgentKind::Claude, &codex_screen("› hi")),
            InputBox::Unseen
        );
    }

    const CODEX_APPROVAL: &str = "\
• Running touch /home/a/probe.txt

  Would you like to run the following command?

  Reason: May I create /home/a/probe.txt as you requested?

  $ touch /home/a/probe.txt

› 1. Yes, proceed (y)
  2. Yes, and don't ask again for commands that start with `touch /home/a/probe.txt` (p)
  3. No, and tell Codex what to do differently (esc)

  Press enter to confirm or esc to cancel
";

    #[test]
    fn codexs_menu_is_read_and_takes_the_place_of_its_input_box() {
        let menu = read_menu_of(AgentKind::Codex, CODEX_APPROVAL).unwrap();
        assert_eq!(menu.options.len(), 3);
        assert_eq!(menu.options[0], "1. Yes, proceed (y)");
        assert_eq!(menu.cursor, 0);
        assert!(
            menu.question
                .contains(&"Would you like to run the following command?".to_string())
        );
        assert_eq!(
            read_input_box_of(AgentKind::Codex, CODEX_APPROVAL),
            InputBox::Unseen
        );
        // A prompt of two lines is no menu: its lines carry no numbers.
        let typed = codex_screen("› a long message that\n  goes on a second line");
        assert_eq!(read_menu_of(AgentKind::Codex, &plain_screen(&typed)), None);
        assert_eq!(read_menu_of(AgentKind::Codex, &codex_screen("› ")), None);
    }
}
