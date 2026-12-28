//! Reading Claude Code session transcripts (one JSON object per line; each
//! assistant content block on a line of its own).

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::model::AgentKind;

/// The longest description kept, in characters.
const DESCRIPTION_MAX: usize = 300;
/// How much of the end of a transcript the conversation view reads.
const CONVERSATION_TAIL: u64 = 2 * 1024 * 1024;
/// A tool call's summary is cut to this many characters.
const TOOL_SUMMARY_MAX: usize = 120;

/// One step of a conversation, as the live view shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    User(String),
    Claude(String),
    /// A tool call: its name and what it was called on.
    Tool(String),
}

/// The transcript of session `session_id`: Claude Code's, in whichever
/// project folder it keeps it under `~/.claude/projects`, or else the one
/// another agent's hooks named, or Codex's own session file.
pub fn find(session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() {
        return None;
    }
    find_claude(session_id)
        .or_else(|| crate::agents::registry::transcript_of(session_id).filter(|p| p.is_file()))
        .or_else(|| crate::agents::codex::find(session_id))
}

/// Claude Code's transcript of session `session_id`.
pub fn find_claude(session_id: &str) -> Option<PathBuf> {
    let projects = PathBuf::from(std::env::var_os("HOME")?).join(".claude/projects");
    let name = format!("{session_id}.jsonl");
    std::fs::read_dir(projects)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

/// Which agent wrote `transcript`, from where and how it is named.
pub fn written_by(transcript: &Path) -> AgentKind {
    if crate::agents::codex::is_session_file(transcript) {
        AgentKind::Codex
    } else if crate::agents::antigravity::is_transcript(transcript) {
        AgentKind::Antigravity
    } else if crate::agents::pi::is_session_file(transcript) {
        AgentKind::Pi
    } else {
        AgentKind::Claude
    }
}

/// The whole lines in the last `CONVERSATION_TAIL` bytes of `transcript`.
fn tail(transcript: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(transcript)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(CONVERSATION_TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    BufReader::new(file).read_to_end(&mut bytes)?;
    if start > 0 {
        // Cut mid-line: the first line is only a part, and may start
        // inside a character.
        let first = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..first);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The prompts, replies and tool calls in the last `CONVERSATION_TAIL`
/// bytes of `transcript`, oldest first. Thinking, tool results and
/// Claude Code's own notes are left out.
pub fn conversation(transcript: &Path) -> std::io::Result<Vec<Said>> {
    let text = tail(transcript)?;
    match written_by(transcript) {
        AgentKind::Codex => return Ok(crate::agents::codex::conversation(&text)),
        AgentKind::Antigravity => return Ok(crate::agents::antigravity::conversation(&text)),
        AgentKind::Pi => return Ok(crate::agents::pi::conversation(&text)),
        AgentKind::Claude => {}
    }
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.starts_with(r#"{"#)
            || !(line.contains(r#""type":"user""#) || line.contains(r#""type":"assistant""#))
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if hidden(&v) {
            continue;
        }
        let content = &v["message"]["content"];
        match v["type"].as_str() {
            Some("user") => {
                if let Some(t) = prompt(&v) {
                    out.push(Said::User(t.to_string()));
                }
            }
            Some("assistant") => {
                for b in content.as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("text") => {
                            if let Some(t) =
                                b["text"].as_str().map(str::trim).filter(|t| !t.is_empty())
                            {
                                out.push(Said::Claude(t.to_string()));
                            }
                        }
                        Some("tool_use") => out.push(Said::Tool(tool_summary(b))),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// The provider and the model of the last reply in a pi session, which can
/// be anyone's.
pub fn pi_model(transcript: &Path) -> Option<(String, String)> {
    crate::agents::pi::last_model(&tail(transcript).ok()?)
}

/// A line Claude Code writes for itself: notes, a subagent's turns, and a
/// compaction's summary, which is written as a prompt but nobody typed it.
fn hidden(v: &Value) -> bool {
    v["isMeta"] == true || v["isSidechain"] == true || v["isCompactSummary"] == true
}

/// The text of a `user` line that is a prompt: not a tool result, and not
/// a command or its output, which come wrapped in tags.
fn prompt(v: &Value) -> Option<&str> {
    let text = match &v["message"]["content"] {
        Value::String(s) => Some(s.as_str()),
        Value::Array(blocks) => blocks
            .iter()
            .find(|b| b["type"] == "text")
            .and_then(|b| b["text"].as_str()),
        _ => None,
    };
    text.map(str::trim)
        .filter(|t| !t.is_empty() && !t.starts_with('<'))
}

/// When session `session_id` was last sent a prompt, typed in its window
/// or sent by aq, as the transcript's timestamp (UTC, so later sorts
/// after). The first time, the end of the transcript is read; after that
/// only what was added since.
pub fn last_prompt_at(session_id: &str) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    type Seen = (PathBuf, u64, Option<String>);
    static SEEN: Mutex<Option<HashMap<String, Seen>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(HashMap::new);
    let path = match seen.get(session_id) {
        Some((p, ..)) => p.clone(),
        None => find(session_id)?,
    };
    let len = std::fs::metadata(&path).ok()?.len();
    if let Some((_, l, at)) = seen.get(session_id)
        && *l == len
    {
        return at.clone();
    }
    let (from, known) = match seen.get(session_id) {
        Some((_, l, at)) if *l < len => (*l, at.clone()),
        _ => (len.saturating_sub(CONVERSATION_TAIL), None),
    };
    let (found, upto) = last_prompt_in(&path, from, len)?;
    let at = found.or(known);
    seen.insert(session_id.to_string(), (path, upto, at.clone()));
    at
}

/// The timestamp of the last prompt in the whole lines between bytes
/// `start` and `len`, and where those lines end: a line still being
/// written is read next time. A line cut at `start` does not parse, so it
/// is passed over.
fn last_prompt_in(path: &Path, start: u64, len: u64) -> Option<(Option<String>, u64)> {
    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(len - start).read_to_end(&mut bytes).ok()?;
    let whole = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    bytes.truncate(whole);
    // The cut at `start` can fall inside a character.
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let kind = written_by(path);
    // Transcripts are large; parse only lines that can be a prompt.
    let may_be_prompt = |l: &&str| match kind {
        AgentKind::Claude => l.contains(r#""type":"user""#),
        AgentKind::Codex => l.contains(r#""role":"user""#),
        AgentKind::Antigravity => true,
        AgentKind::Pi => l.contains(r#""role":"user""#),
    };
    let is_prompt = |v: &Value| match kind {
        AgentKind::Claude => v["type"] == "user" && !hidden(v) && prompt(v).is_some(),
        AgentKind::Codex => crate::agents::codex::prompt(v).is_some(),
        AgentKind::Antigravity => crate::agents::antigravity::prompt(v).is_some(),
        AgentKind::Pi => crate::agents::pi::prompt(v).is_some(),
    };
    let at = lines
        .into_iter()
        .rev()
        .filter(|l| l.starts_with('{'))
        .filter(may_be_prompt)
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(is_prompt)
        .and_then(|v| {
            let at = v["timestamp"].as_str().or_else(|| v["created_at"].as_str());
            at.map(str::to_string)
        });
    Some((at, start + whole as u64))
}

/// `Name(what)`: the command's first line, or the file or pattern.
fn tool_summary(block: &Value) -> String {
    let name = block["name"].as_str().unwrap_or("tool");
    let input = &block["input"];
    let what = [
        "command",
        "file_path",
        "pattern",
        "url",
        "description",
        "prompt",
    ]
    .iter()
    .find_map(|k| input[*k].as_str())
    .and_then(|s| s.lines().next())
    .unwrap_or("");
    let what: String = what.chars().take(TOOL_SUMMARY_MAX).collect();
    if what.is_empty() {
        name.to_string()
    } else {
        format!("{name}({what})")
    }
}

/// The last assistant text block before the `tool_use` with id
/// `tool_use_id`, cut to 300 characters. If that `tool_use` is not in the
/// file yet, the latest text block is the one before it. Only the end of
/// the transcript is read, as the edit was just asked for.
pub fn description_before(transcript: &Path, tool_use_id: &str) -> Option<String> {
    let text = tail(transcript).ok()?;
    // Another agent's file does not name the call: its latest text is the
    // one before it.
    match written_by(transcript) {
        AgentKind::Codex => return crate::agents::codex::last_said(&text).map(cut),
        AgentKind::Antigravity => {
            return crate::agents::antigravity::last_said(&text).map(cut);
        }
        AgentKind::Pi => return crate::agents::pi::last_said(&text).map(cut),
        AgentKind::Claude => {}
    }
    let mut last: Option<String> = None;
    for line in text.lines() {
        // Transcripts are large; parse only lines that can matter.
        let has_id = !tool_use_id.is_empty() && line.contains(tool_use_id);
        if !has_id && !line.contains(r#""type":"text""#) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["type"] != "assistant" {
            continue;
        }
        for block in v["message"]["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(text) = block["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        last = Some(text.trim().to_string());
                    }
                }
                Some("tool_use") if block["id"] == tool_use_id => return last.map(cut),
                _ => {}
            }
        }
    }
    last.map(cut)
}

/// What Claude wrote since the last prompt, its text blocks joined.
pub fn last_reply(said: &[Said]) -> Option<String> {
    let start = said
        .iter()
        .rposition(|s| matches!(s, Said::User(_)))
        .map_or(0, |i| i + 1);
    let text: Vec<&str> = said[start..]
        .iter()
        .filter_map(|s| match s {
            Said::Claude(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    (!text.is_empty()).then(|| text.join("\n\n"))
}

/// The end of `said` from its `n`th prompt from the end: its last `n`
/// turns, or all of it when it has fewer.
pub fn last_turns(said: &[Said], n: usize) -> &[Said] {
    let start = said
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, s)| matches!(s, Said::User(_)))
        .nth(n.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    &said[start..]
}

/// The most of a conversation a handoff prompt carries, in characters.
const HANDOFF_MAX: usize = 12_000;

/// The first prompt of an agent taking over a session of agent `from`:
/// the latest turns of `said` that fit in `HANDOFF_MAX` (at least the end
/// of the last one), and where the whole `transcript` is. With `old`, the
/// agent starts in a new worktree, and `old` is the session's folder.
pub fn handoff_prompt(
    from: AgentKind,
    transcript: &Path,
    said: &[Said],
    old: Option<&Path>,
) -> String {
    let mut recent = Vec::new();
    let mut used = 0;
    for s in said.iter().rev() {
        let line = match s {
            Said::User(t) => format!("User: {t}"),
            Said::Claude(t) => format!("{}: {t}", from.name()),
            Said::Tool(t) => format!("Tool: {t}"),
        };
        let size = line.chars().count();
        if used + size > HANDOFF_MAX {
            if recent.is_empty() {
                recent.push(line.chars().skip(size - HANDOFF_MAX).collect());
            }
            break;
        }
        used += size;
        recent.push(line);
    }
    recent.reverse();
    let place = match old {
        Some(dir) => format!(
            "You are in a new git worktree of its repository. The session \
             worked in {}, and any changes it did not commit are there, not \
             here.",
            dir.display()
        ),
        None => "It worked in this folder. Check the working tree before you \
                 change anything."
            .to_string(),
    };
    format!(
        "Take over this work from a {} session. {place} Its whole transcript \
         is at {}. Its latest turns, older ones left out:\n\n{}",
        from.product(),
        transcript.display(),
        recent.join("\n\n")
    )
}

/// The command to type into the `!` shell: the last one Claude's latest
/// reply suggests you run yourself, as a `! command` or else as a plain
/// command; with neither, the last `! command` of an earlier reply.
pub fn last_command(said: &[Said]) -> Option<String> {
    let reply = last_reply(said);
    let reply = reply.as_deref();
    reply
        .and_then(last_bang_in)
        .or_else(|| reply.and_then(last_plain_in))
        .or_else(|| last_bang_command(said))
}

/// Languages of a code block that mark it as shell commands.
const SHELL_LANGS: [&str; 6] = ["sh", "bash", "zsh", "shell", "console", "fish"];

/// The last plain command in `text`: a code block marked as shell, or one
/// that starts with `sudo ` or a `$ ` prompt, or inline code that starts
/// with `sudo `. Of a block with `$ ` prompts, only the prompted lines.
fn last_plain_in(text: &str) -> Option<String> {
    let mut last = None;
    // The language and lines of the block being read.
    let mut block: Option<(&str, Vec<&str>)> = None;
    for line in text.lines() {
        if let Some(lang) = line.trim_start().strip_prefix("```") {
            match block.take() {
                Some((lang, lines)) => {
                    let first = lines.iter().find(|l| !l.trim().is_empty()).copied();
                    let prompted = lines.iter().any(|l| l.trim_start().starts_with("$ "));
                    let shell = SHELL_LANGS.contains(&lang)
                        || prompted
                        || first.is_some_and(|l| l.trim_start().starts_with("sudo "));
                    let command = if prompted {
                        lines
                            .iter()
                            .filter_map(|l| l.trim_start().strip_prefix("$ "))
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        lines.join("\n")
                    };
                    if shell && !command.trim().is_empty() {
                        last = Some(command.trim().to_string());
                    }
                }
                None => block = Some((lang.trim(), Vec::new())),
            }
        } else if let Some((_, lines)) = &mut block {
            lines.push(line);
        } else {
            for (i, piece) in line.split('`').enumerate() {
                if i % 2 == 1 && piece.trim_start().starts_with("sudo ") {
                    last = Some(piece.trim().to_string());
                }
            }
        }
    }
    last
}

/// The last command Claude suggested you run yourself with Claude Code's
/// `!` prefix: inline as `` `! cmd` ``, or a line `! cmd` (a line ending in
/// `\` takes the next one with it). Without the `! `. Placeholders such as
/// `! <command>` are skipped.
fn last_bang_command(said: &[Said]) -> Option<String> {
    said.iter().rev().find_map(|s| match s {
        Said::Claude(text) => last_bang_in(text),
        _ => None,
    })
}

fn last_bang_in(text: &str) -> Option<String> {
    let mut found: Vec<(usize, String)> = Vec::new();
    // Inline code: the odd pieces between backticks.
    let mut at = 0;
    for (i, piece) in text.split('`').enumerate() {
        if i % 2 == 1
            && let Some(cmd) = piece.strip_prefix("! ")
        {
            found.push((at, cmd.trim().to_string()));
        }
        at += piece.len() + 1;
    }
    // Whole lines, joining continuations.
    let lines: Vec<&str> = text.lines().collect();
    let mut at = 0;
    let mut i = 0;
    while i < lines.len() {
        let start = at;
        at += lines[i].len() + 1;
        if let Some(first) = lines[i].trim_start().strip_prefix("! ") {
            let mut cmd = first.trim_end().to_string();
            while cmd.ends_with('\\') && i + 1 < lines.len() {
                i += 1;
                at += lines[i].len() + 1;
                cmd.push('\n');
                cmd.push_str(lines[i].trim_end());
            }
            found.push((start, cmd));
        }
        i += 1;
    }
    found
        .into_iter()
        .filter(|(_, c)| !c.is_empty() && !c.starts_with('<'))
        .max_by_key(|(at, _)| *at)
        .map(|(_, c)| c)
}

fn cut(text: String) -> String {
    text.chars().take(DESCRIPTION_MAX).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcript.jsonl")
    }

    #[test]
    fn last_turns_starts_at_the_nth_prompt_from_the_end() {
        let said = [
            Said::User("one".into()),
            Said::Claude("a".into()),
            Said::User("two".into()),
            Said::Tool("Read(x)".into()),
            Said::User("three".into()),
            Said::Claude("c".into()),
        ];
        assert_eq!(last_turns(&said, 2), &said[2..]);
        assert_eq!(last_turns(&said, 1), &said[4..]);
        assert_eq!(last_turns(&said, 5), &said[..], "fewer turns: all of it");
        assert_eq!(last_turns(&[], 2), &[] as &[Said]);
    }

    #[test]
    fn a_handoff_prompt_keeps_the_latest_turns_that_fit() {
        let path = Path::new("/t/s.jsonl");
        let said = [
            Said::User("old task".into()),
            Said::Claude("a".repeat(HANDOFF_MAX)),
            Said::User("finish the fix".into()),
            Said::Tool("Bash(cargo test)".into()),
        ];
        let prompt = handoff_prompt(AgentKind::Codex, path, &said, None);
        assert!(prompt.contains("a Codex session"), "{prompt}");
        assert!(prompt.contains("/t/s.jsonl"));
        assert!(prompt.contains("User: finish the fix\n\nTool: Bash(cargo test)"));
        assert!(!prompt.contains("old task"));
        assert!(!prompt.contains('a'.to_string().repeat(100).as_str()));
        assert!(prompt.contains("It worked in this folder"));
    }

    #[test]
    fn a_handoff_prompt_in_a_worktree_names_the_old_folder() {
        let said = [Said::User("finish the fix".into())];
        let old = Path::new("/w/api");
        let prompt = handoff_prompt(AgentKind::Claude, Path::new("/t/s.jsonl"), &said, Some(old));
        assert!(prompt.contains("new git worktree"), "{prompt}");
        assert!(prompt.contains("worked in /w/api"), "{prompt}");
    }

    #[test]
    fn a_handoff_prompt_keeps_the_end_of_a_turn_too_long_to_fit() {
        let said = [Said::User(format!("{}end", "x".repeat(HANDOFF_MAX)))];
        let prompt = handoff_prompt(AgentKind::Claude, Path::new("/t/s.jsonl"), &said, None);
        assert!(prompt.ends_with("xend"), "{prompt}");
        assert!(prompt.chars().count() < HANDOFF_MAX + 300);
    }

    #[test]
    fn the_last_bang_command_is_found_inline_or_on_a_line() {
        use super::{Said, last_bang_command};
        let said = vec![
            Said::Claude("Run `! aws sso login --profile nodo` first.".into()),
            Said::User("done".into()),
            Said::Claude(
                "Now this, then `! <command>` for anything else:\n\n```\n! sudo apt install \\\n    jq\n```\nand `ls` too."
                    .into(),
            ),
            Said::Tool("Bash(! not this)".into()),
        ];
        assert_eq!(
            last_bang_command(&said).as_deref(),
            Some("sudo apt install \\\n    jq")
        );
        assert_eq!(
            last_bang_command(&said[..2]).as_deref(),
            Some("aws sso login --profile nodo")
        );
        assert_eq!(
            last_bang_command(&[Said::Claude("no `!` here".into())]),
            None
        );
    }

    #[test]
    fn a_plain_command_in_the_latest_reply_is_typed_in_when_it_has_no_bang() {
        use super::{Said, last_command};
        let old = Said::Claude("Run `! aws sso login` first.".into());
        let asked = Said::User("done".into());
        let command =
            |text: &str| last_command(&[old.clone(), asked.clone(), Said::Claude(text.into())]);
        assert_eq!(
            command("Please run `sudo apt install jq` and tell me.").as_deref(),
            Some("sudo apt install jq")
        );
        assert_eq!(
            command("Run this:\n\n```bash\ngh auth login\n```\nthen `ls`.").as_deref(),
            Some("gh auth login")
        );
        assert_eq!(
            command("```\n$ sudo systemctl restart aq\nok\n```").as_deref(),
            Some("sudo systemctl restart aq")
        );
        // A `! command` in the same reply comes first.
        assert_eq!(
            command("`! make login`, or `sudo make install`.").as_deref(),
            Some("make login")
        );
        // Code that is no command leaves the earlier `! command`.
        assert_eq!(
            command("I changed `src/main.rs`:\n```rust\nfn main() {}\n```").as_deref(),
            Some("aws sso login")
        );
    }

    #[test]
    fn the_last_prompt_is_the_last_one_typed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            r#"{"type":"user","timestamp":"2026-11-12T10:00:00Z","message":{"content":"first"}}"#,
            r#"{"type":"user","timestamp":"2026-11-12T10:05:00Z","message":{"content":[{"type":"text","text":"second"}]}}"#,
            r#"{"type":"assistant","timestamp":"2026-11-12T10:06:00Z","message":{"content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"user","timestamp":"2026-11-12T10:07:00Z","message":{"content":[{"type":"tool_result","content":"x"}]}}"#,
            r#"{"type":"user","timestamp":"2026-11-12T10:08:00Z","message":{"content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"user","timestamp":"2026-11-12T10:09:00Z","isCompactSummary":true,"message":{"content":"This session is being continued"}}"#,
        ];
        let text = lines.join("\n") + "\n";
        let len = text.len() as u64;
        std::fs::write(&path, &text).unwrap();
        assert_eq!(
            last_prompt_in(&path, 0, len),
            Some((Some("2026-11-12T10:05:00Z".into()), len))
        );
        // Only what was added since: no prompt in it.
        let tail = text.find(r#"{"type":"assistant""#).unwrap() as u64;
        assert_eq!(last_prompt_in(&path, tail, len), Some((None, len)));
        // A line still being written is left for next time.
        std::fs::write(&path, format!("{text}{{\"type\":\"user\"")).unwrap();
        assert_eq!(last_prompt_in(&path, tail, len + 14), Some((None, len)));
    }

    #[test]
    fn a_long_conversation_cut_inside_a_character_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let last = r#"{"type":"user","message":{"content":"go on"}}"#;
        // The 2 MiB cut falls on the second byte of a "·".
        let filler = "·".repeat(CONVERSATION_TAIL as usize / 2);
        let text = format!("x{filler}\n{last}");
        std::fs::write(&path, &text).unwrap();
        assert_eq!(conversation(&path).unwrap(), [Said::User("go on".into())]);
    }

    #[test]
    fn conversation_keeps_prompts_replies_and_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let lines = [
            r#"{"type":"user","message":{"content":"add a rate limit"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"Caveat: meta"}}"#,
            r#"{"type":"user","isCompactSummary":true,"message":{"content":"This session is being continued"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hm"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"I will read it."}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test\nmore"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/a/x.rs"}}]}}"#,
            r#"{"type":"system","content":"x"}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(
            conversation(&path).unwrap(),
            [
                Said::User("add a rate limit".into()),
                Said::Claude("I will read it.".into()),
                Said::Tool("Bash(cargo test)".into()),
                Said::Tool("Edit(/a/x.rs)".into()),
            ]
        );
    }

    #[test]
    fn description_is_text_before_tool_use() {
        assert_eq!(
            description_before(&fixture(), "toolu_edit").as_deref(),
            Some(
                "Return 429 when a client runs out of tokens.\n\
                 The plan says limits must be visible to clients."
            )
        );
        assert_eq!(
            description_before(&fixture(), "toolu_read").as_deref(),
            Some("I will read the handler first.")
        );
    }

    #[test]
    fn unwritten_tool_use_takes_the_latest_text() {
        assert_eq!(
            description_before(&fixture(), "toolu_later").as_deref(),
            Some("Now the tests.")
        );
    }

    #[test]
    fn description_of_a_long_transcript_comes_from_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.jsonl");
        let old = serde_json::json!({"type": "assistant", "message": {"role": "assistant",
            "content": [{"type": "text", "text": "an old reply"}]}});
        let filler = "x".repeat(CONVERSATION_TAIL as usize);
        let now = serde_json::json!({"type": "assistant", "message": {"role": "assistant",
            "content": [{"type": "text", "text": "Fix the limit"},
                        {"type": "tool_use", "id": "toolu_x", "name": "Edit", "input": {}}]}});
        std::fs::write(&file, format!("{old}\n{filler}\n{now}\n")).unwrap();
        assert_eq!(
            description_before(&file, "toolu_x").as_deref(),
            Some("Fix the limit")
        );
    }

    #[test]
    fn description_is_cut_and_missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.jsonl");
        let long = "x".repeat(400);
        let line = serde_json::json!({"type": "assistant", "message": {"role": "assistant",
            "content": [{"type": "text", "text": long}]}});
        std::fs::write(&file, format!("{line}\nnot json\n")).unwrap();
        assert_eq!(
            description_before(&file, "toolu_x").map(|d| d.chars().count()),
            Some(300)
        );
        assert_eq!(description_before(&dir.path().join("none"), "t"), None);
    }
}
