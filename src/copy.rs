//! What `c` copies from a card: its web links, one-time codes, commands
//! and shell code blocks, and the command of a permission card. With more
//! than one, it copies them all and opens a list to choose from.

use crossterm::event::{KeyCode, KeyEvent};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::app::{App, Effect, Overlay};
use crate::model::{Card, CardKind};

/// The list `c` opens: every text found, ticked or not. What is ticked is
/// what is copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyPick {
    pub texts: Vec<String>,
    pub ticked: Vec<bool>,
    pub cursor: usize,
    /// The folder of the project the texts came from, and its name, for
    /// the shell `!` opens.
    pub project: (PathBuf, String),
}

impl CopyPick {
    /// The ticked texts, one to a line.
    fn joined(&self) -> String {
        self.texts
            .iter()
            .zip(&self.ticked)
            .filter(|(_, on)| **on)
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl App {
    /// Copies every text of `found`. With more than one it opens the list,
    /// all ticked, unless another window is open. `place` says where
    /// nothing was found. `project` is the folder the texts came from, and
    /// its name.
    pub(crate) fn copy_all(
        &mut self,
        found: Vec<String>,
        place: &str,
        project: (PathBuf, String),
    ) -> Vec<Effect> {
        match found.len() {
            0 => {
                self.set_status(format!("Nothing to copy {place}: no link and no code"));
                Vec::new()
            }
            1 => {
                self.set_status(format!("Copied {}", short(&found[0])));
                vec![Effect::CopyText(found[0].clone())]
            }
            n => {
                let pick = CopyPick {
                    ticked: vec![true; n],
                    cursor: n - 1,
                    texts: found,
                    project,
                };
                let text = pick.joined();
                self.set_status(format!("Copied all {n}: Space unticks one"));
                if self.overlay.is_none() {
                    self.overlay = Some(Overlay::Copy(pick));
                }
                vec![Effect::CopyText(text)]
            }
        }
    }

    /// In the copy list: j/k move, Space ticks or unticks and copies what
    /// is ticked, `a` ticks all or none, Enter copies only the row under
    /// the cursor and closes, `!` types it in the project's shell, Esc
    /// closes.
    pub(crate) fn on_copy_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(Overlay::Copy(pick)) = &mut self.overlay else {
            return Vec::new();
        };
        let last = pick.texts.len() - 1;
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => pick.cursor = (pick.cursor + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => pick.cursor = pick.cursor.saturating_sub(1),
            KeyCode::Char(' ') | KeyCode::Char('a') => {
                if key.code == KeyCode::Char('a') {
                    let all = !pick.ticked.iter().all(|on| *on);
                    pick.ticked.fill(all);
                } else {
                    pick.ticked[pick.cursor] ^= true;
                }
                let n = pick.ticked.iter().filter(|on| **on).count();
                if n == 0 {
                    self.set_status("Nothing ticked: the last copy stays");
                    return Vec::new();
                }
                let text = pick.joined();
                self.set_status(format!("Copied {n} of {}", last + 1));
                return vec![Effect::CopyText(text)];
            }
            KeyCode::Enter => {
                let text = pick.texts[pick.cursor].clone();
                self.overlay = None;
                self.set_status(format!("Copied {}", short(&text)));
                return vec![Effect::CopyText(text)];
            }
            KeyCode::Char('!') => {
                let (dir, name) = pick.project.clone();
                let command = pick.texts[pick.cursor].clone();
                self.overlay = None;
                return vec![Effect::Shell {
                    dir,
                    title: format!("Shell in {name}"),
                    session_id: None,
                    command: Some(command),
                }];
            }
            KeyCode::Esc | KeyCode::Char('q' | 'c') => self.overlay = None,
            _ => {}
        }
        Vec::new()
    }
}

/// The first line of `text`, cut at 60 characters.
fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut shown: String = line.chars().take(60).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    shown
}

/// The texts on `card` worth copying, in the order they end on it, so the
/// last is the likeliest. None is empty and none repeats.
pub fn candidates(card: &Card) -> Vec<String> {
    let mut found = Vec::new();
    let repo = repo_link(&card.checkout.0);
    let repo = repo.as_deref();
    match &card.kind {
        CardKind::Question(qc) => in_text(&qc.text, &mut found, repo),
        CardKind::Tell(tc) => in_text(&tc.message.text, &mut found, repo),
        CardKind::Login(lc) => in_text(&lc.ask.text, &mut found, repo),
        CardKind::Menu(mc) => {
            for line in mc.menu.question.iter().chain(&mc.menu.options) {
                in_text(line, &mut found, repo);
            }
        }
        CardKind::Choice(cc) => in_json(&cc.input, &mut |s| in_text(s, &mut found, repo)),
        // A tool's input is not prose: a backtick in it is the shell's or
        // a file's, so only its links count, and then its command.
        CardKind::Permission(pc) => {
            in_json(&pc.tool_input, &mut |s| {
                for line in s.lines() {
                    found.extend(links(line).into_iter().map(|(_, link)| link));
                }
            });
            if let Some(command) = pc.tool_input.get("command").and_then(Value::as_str) {
                found.push(command.trim().to_string());
            }
        }
        _ => {}
    }
    without_repeats(found)
}

/// The texts in the markdown `text` worth copying, as `candidates` gives
/// a card's. `dir` is the session's folder, for its GitHub repo.
pub fn in_reply(text: &str, dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    in_text(text, &mut found, repo_link(dir).as_deref());
    without_repeats(found)
}

/// `found` without empty texts, and with only the last of each text.
fn without_repeats(found: Vec<String>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for text in found.into_iter().rev() {
        if !text.is_empty() && !kept.contains(&text) {
            kept.push(text);
        }
    }
    kept.reverse();
    kept
}

/// Calls `each` with every string in `value`.
fn in_json(value: &Value, each: &mut impl FnMut(&str)) {
    match value {
        Value::String(s) => each(s),
        Value::Array(items) => items.iter().for_each(|v| in_json(v, each)),
        Value::Object(map) => map.values().for_each(|v| in_json(v, each)),
        _ => {}
    }
}

/// The links, shell code blocks, and backticked commands and one-time
/// codes of markdown `text`. With `repo`, the link of a GitHub repo, a
/// `#123` becomes the link of that PR or issue.
fn in_text(text: &str, found: &mut Vec<String>, repo: Option<&str>) {
    in_text_with(text, found, &on_path, repo);
}

/// `in_text`, with `on_path` saying whether a program is installed.
fn in_text_with(
    text: &str,
    found: &mut Vec<String>,
    on_path: &dyn Fn(&str) -> bool,
    repo: Option<&str>,
) {
    let kind = number_kind(text);
    // The code block being read, and whether it is shell.
    let mut block: Option<(String, bool)> = None;
    // A line whose backticked text runs on to the next line, which is
    // read joined to it, so a command the reply broke in two is found.
    let mut open = String::new();
    for line in text.lines().chain([""]) {
        let joined;
        let line = if open.is_empty() {
            line
        } else if line.trim().is_empty() || line.trim_start().starts_with("```") {
            // The paragraph or the text ended with the backticks still open.
            read_line(&std::mem::take(&mut open), found, on_path, repo, kind);
            line
        } else {
            joined = format!("{} {}", std::mem::take(&mut open), line.trim_start());
            &joined
        };
        if block.is_none()
            && !line.trim_start().starts_with("```")
            && line.matches('`').count() % 2 == 1
        {
            open = line.to_string();
            continue;
        }
        if let Some(tag) = line.trim_start().strip_prefix("```") {
            match block.take() {
                Some((code, true)) => found.push(code.trim_end().to_string()),
                Some((_, false)) => {}
                None => block = Some((String::new(), shell_tag(tag.trim()))),
            }
            continue;
        }
        match &mut block {
            Some((code, _)) => {
                found.extend(links(line).into_iter().map(|(_, link)| link));
                code.push_str(line);
                code.push('\n');
            }
            None => read_line(line, found, on_path, repo, kind),
        }
    }
}

/// The links, backticked commands and codes, and `#123`s of one line of
/// prose, in the order they end.
fn read_line(
    line: &str,
    found: &mut Vec<String>,
    on_path: &dyn Fn(&str) -> bool,
    repo: Option<&str>,
    kind: &str,
) {
    let mut here = links(line);
    here.extend(
        spans(line)
            .into_iter()
            .filter(|(_, s)| is_code(s) || is_command(s, on_path)),
    );
    if let Some(repo) = repo {
        here.extend(numbers(line, repo, kind));
    }
    here.sort_by_key(|(end, _)| *end);
    found.extend(here.into_iter().map(|(_, text)| text));
}

/// What a `#123` in `text` links to: `pull` when the text speaks of PRs
/// and never of issues, else `issues`, which GitHub sends on to the PR
/// when the number is one.
fn number_kind(text: &str) -> &'static str {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |w: &[&str]| words.iter().any(|x| w.contains(x));
    let pr = lower.contains("pull request") || has(&["pr", "prs"]);
    if pr && !has(&["issue", "issues"]) {
        "pull"
    } else {
        "issues"
    }
}

/// The link of each `#123` in `line` outside backticks, with where it
/// ends. `kind` is `pull` or `issues`.
fn numbers(line: &str, repo: &str, kind: &str) -> Vec<(usize, String)> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut found = Vec::new();
    let mut start = 0;
    for (i, part) in line.split('`').enumerate() {
        if i % 2 == 0 {
            for (at, _) in part.match_indices('#') {
                let rest = &part[at + 1..];
                let digits = rest.chars().take_while(char::is_ascii_digit).count();
                if digits > 0
                    && !word(part[..at].chars().next_back())
                    && !word(rest[digits..].chars().next())
                {
                    let end = start + at + 1 + digits;
                    found.push((end, format!("{repo}/{kind}/{}", &rest[..digits])));
                }
            }
        }
        start += part.len() + 1;
    }
    found
}

/// `https://github.com/<owner>/<repo>` for the `origin` remote of the
/// checkout at `dir`, if it is on GitHub. Each folder is asked once.
fn repo_link(dir: &Path) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashMap<PathBuf, Option<String>>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    seen.get_or_insert_with(HashMap::new)
        .entry(dir.to_path_buf())
        .or_insert_with(|| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["remote", "get-url", "origin"])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())?;
            let url = String::from_utf8_lossy(&out.stdout);
            let (owner, repo) = crate::flag::facts::parse_github_url(url.trim())?;
            Some(format!("https://github.com/{owner}/{repo}"))
        })
        .clone()
}

/// Whether a code block tagged `tag` holds shell: no tag, or a shell's.
fn shell_tag(tag: &str) -> bool {
    matches!(
        tag,
        "" | "sh" | "bash" | "zsh" | "shell" | "console" | "fish"
    )
}

/// Whether `s` is a one-time code, such as `AB12-CD34`: capitals and
/// digits in groups split by dashes.
fn is_code(s: &str) -> bool {
    (6..=24).contains(&s.len())
        && s.contains('-')
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-')
}

/// Programs whose names are also everyday words, so "go ahead" or "say
/// so" in backticks is not taken for a command without a sign that it is.
const WORD_PROGRAMS: [&str; 20] = [
    "go", "do", "yes", "say", "see", "look", "more", "less", "time", "watch", "which", "who",
    "find", "sort", "test", "true", "false", "help", "wait", "try",
];

/// Whether `s` is a command line: a program on the PATH, or a path to
/// one, after any `NAME=value` settings, and at least one argument. A
/// lone word is a name being mentioned, not a command. A program named
/// like an everyday word also needs an argument that looks technical: a
/// flag, a path, a setting or a number.
fn is_command(s: &str, on_path: &dyn Fn(&str) -> bool) -> bool {
    let mut words = s.split_whitespace().skip_while(|w| {
        w.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    });
    let Some(program) = words.next() else {
        return false;
    };
    let args: Vec<&str> = words.collect();
    let technical = |w: &&str| {
        w.starts_with('-')
            || w.chars()
                .any(|c| matches!(c, '/' | '.' | '=' | '~') || c.is_ascii_digit())
    };
    if WORD_PROGRAMS.contains(&program) && !args.iter().any(technical) {
        return false;
    }
    !args.is_empty()
        && (program.starts_with("./")
            || program.starts_with('/')
            || program.starts_with("~/")
            || on_path(program))
}

/// Whether a program called `name` is in a folder on the PATH. The
/// folders are read once.
fn on_path(name: &str) -> bool {
    use std::collections::HashSet;
    use std::sync::OnceLock;
    static NAMES: OnceLock<HashSet<String>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let path = std::env::var_os("PATH").unwrap_or_default();
            std::env::split_paths(&path)
                .filter_map(|dir| std::fs::read_dir(dir).ok())
                .flatten()
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect()
        })
        .contains(name)
}

/// Each `http://` or `https://` link in `line` with where it ends, without
/// the brackets, quotes or full stop around it.
fn links(line: &str) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = line[from..].find("http").map(|i| from + i) {
        let rest = &line[at..];
        from = at + "http".len();
        if !(rest.starts_with("http://") || rest.starts_with("https://")) {
            continue;
        }
        let len = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '`' | ')' | ']')
            })
            .unwrap_or(rest.len());
        from = at + len;
        let link = rest[..len].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if link
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.is_empty())
        {
            found.push((at + link.len(), link.to_string()));
        }
    }
    found
}

/// Words that put a sample after them, such as "like `ABCD-1234`".
const EXAMPLE_WORDS: [&str; 6] = ["like", "e.g.", "eg", "such as", "for example", "say"];

/// Each text between two backticks in `line`, with where it ends. A
/// sample, such as "like `ABCD-1234`", is left out.
fn spans(line: &str) -> Vec<(usize, String)> {
    let parts: Vec<&str> = line.split('`').collect();
    let mut found = Vec::new();
    let mut end = 0;
    for (i, part) in parts.iter().enumerate() {
        end += part.len() + 1;
        let sample = i > 0 && {
            let before = parts[i - 1]
                .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ':' | '('))
                .to_lowercase();
            EXAMPLE_WORDS.iter().any(|w| {
                before
                    .strip_suffix(w)
                    .is_some_and(|rest| !rest.ends_with(|c: char| c.is_alphanumeric()))
            })
        };
        if i % 2 == 1 && i + 1 < parts.len() && !part.trim().is_empty() && !sample {
            found.push((end, part.trim().to_string()));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Vec<String> {
        let mut found = Vec::new();
        in_text_with(
            s,
            &mut found,
            &|p| matches!(p, "git" | "curl" | "cargo" | "gh"),
            None,
        );
        found
    }

    #[test]
    fn links_are_found_without_what_surrounds_them() {
        assert_eq!(
            text("see http://a.io/x, then (https://b.io/y?z=1)."),
            ["http://a.io/x", "https://b.io/y?z=1"]
        );
        assert_eq!(text("no link, only https:// and plain text"), [""; 0]);
    }

    #[test]
    fn commands_codes_and_shell_blocks_are_found_in_the_order_they_end() {
        assert_eq!(
            text(
                "Open https://github.com/login/device and enter `AB12-CD34`.\n\
                 Then run `curl https://c.io/p` or:\n\
                 ```sh\ncargo build\n  cargo test `x`\n```\n\
                 ```rust\nfn main() {}\n```\n\
                 An open ` is no code, nor is an open block:\n```\nlost"
            ),
            [
                "https://github.com/login/device",
                "AB12-CD34",
                "https://c.io/p",
                "curl https://c.io/p",
                "cargo build\n  cargo test `x`",
            ]
        );
    }

    #[test]
    fn words_names_and_paths_in_backticks_are_not_commands() {
        assert_eq!(
            text(
                "Press `c`, set `disableAllHooks`, see `src/theme.rs` on \
                 `feat/0-x`, then `MAIN BRANCH`, `go ahead`, `claude`, `true`.\n\
                 Run `git push`, `RUST_LOG=debug cargo run -q` and `./run.sh --fast`."
            ),
            ["git push", "RUST_LOG=debug cargo run -q", "./run.sh --fast"]
        );
        let mut found = Vec::new();
        in_text_with(
            "Say `go ahead` or `yes please`, then run `go test ./...` and `find . -name x`.",
            &mut found,
            &|_| true,
            None,
        );
        assert_eq!(found, ["go test ./...", "find . -name x"]);
    }

    #[test]
    fn numbers_become_links_to_the_sessions_repo() {
        let find = |text: &str| {
            let mut found = Vec::new();
            in_text_with(text, &mut found, &|_| false, Some("https://github.com/o/r"));
            found
        };
        assert_eq!(
            find(
                "#112 was merged.\nThe only open pull request is #87.\n\
                 Did you mean #87? Not `#6`, a#7, #8b or C#."
            ),
            [
                "https://github.com/o/r/pull/112",
                "https://github.com/o/r/pull/87",
                "https://github.com/o/r/pull/87",
            ]
        );
        assert_eq!(
            find("PR #3 closes issue #4."),
            [
                "https://github.com/o/r/issues/3",
                "https://github.com/o/r/issues/4",
            ]
        );
        assert!(text("Merged #112.").is_empty(), "no repo, no link");
    }

    #[test]
    fn a_command_broken_over_two_lines_is_found_as_one() {
        assert_eq!(
            text(
                "Then run `cargo install --path .\n  --force` and see\n\
                 https://c.io/p. A stray ` stops at the paragraph's end.\n\n\
                 Run `git push`."
            ),
            [
                "cargo install --path . --force",
                "https://c.io/p",
                "git push"
            ]
        );
    }

    #[test]
    fn a_sample_after_like_or_such_as_is_left_out() {
        assert_eq!(
            text(
                "Eight characters, like `ABCD-1234`, or e.g. `WXYZ-9876`.\n\
                 Commands such as `git push` are held. Your code is `QRST-5678`.\n\
                 Unlike `JKLM-4321` this one counts."
            ),
            ["QRST-5678", "JKLM-4321"]
        );
    }
}
