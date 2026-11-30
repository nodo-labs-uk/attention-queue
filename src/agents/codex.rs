//! What is Codex's own: its patches, its session files and its models.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::transcript::Said;

/// One file of an `apply_patch` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePatch {
    pub path: String,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A new file with these lines.
    Add(Vec<String>),
    Delete,
    /// Hunks to place in the file, in order.
    Update(Vec<Hunk>),
}

/// Lines to find in a file and the lines that take their place.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub old: Vec<String>,
    pub new: Vec<String>,
}

/// The files of the patch Codex gives `apply_patch`, in order.
pub fn parse_patch(patch: &str) -> Vec<FilePatch> {
    let mut files: Vec<FilePatch> = Vec::new();
    for line in patch.lines() {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            files.push(FilePatch {
                path: path.trim().into(),
                change: Change::Add(Vec::new()),
            });
        } else if let Some(path) = line.strip_prefix("*** Delete File: ") {
            files.push(FilePatch {
                path: path.trim().into(),
                change: Change::Delete,
            });
        } else if let Some(path) = line.strip_prefix("*** Update File: ") {
            files.push(FilePatch {
                path: path.trim().into(),
                change: Change::Update(Vec::new()),
            });
        } else if line.starts_with("*** ") {
            // Begin Patch, End Patch, End of File, and Move to: the file is
            // shown under the name it has now.
        } else if let Some(file) = files.last_mut() {
            match &mut file.change {
                Change::Add(lines) => lines.push(line.strip_prefix('+').unwrap_or(line).into()),
                Change::Delete => {}
                Change::Update(hunks) => {
                    if line.starts_with("@@") {
                        hunks.push(Hunk::default());
                        continue;
                    }
                    if hunks.is_empty() {
                        hunks.push(Hunk::default());
                    }
                    let Some(hunk) = hunks.last_mut() else {
                        continue;
                    };
                    match line.split_at_checked(1) {
                        Some(("-", rest)) => hunk.old.push(rest.into()),
                        Some(("+", rest)) => hunk.new.push(rest.into()),
                        Some((" ", rest)) => {
                            hunk.old.push(rest.into());
                            hunk.new.push(rest.into());
                        }
                        // A context line that lost its leading space.
                        _ => {
                            hunk.old.push(line.into());
                            hunk.new.push(line.into());
                        }
                    }
                }
            }
        }
    }
    files
}

/// `current` with `hunks` placed, each after the one before it. `None` if
/// one cannot be found, as when the file changed since Codex read it.
pub fn apply_hunks(current: &str, hunks: &[Hunk]) -> Option<String> {
    let mut lines: Vec<&str> = current.lines().collect();
    let mut from = 0;
    for hunk in hunks {
        if hunk.old.is_empty() {
            // Nothing to find: the lines go at the end.
            lines.extend(hunk.new.iter().map(String::as_str));
            from = lines.len();
            continue;
        }
        let at = find_lines(&lines, &hunk.old, from, |a, b| a == b)
            .or_else(|| find_lines(&lines, &hunk.old, from, |a, b| a.trim() == b.trim()))?;
        lines.splice(at..at + hunk.old.len(), hunk.new.iter().map(String::as_str));
        from = at + hunk.new.len();
    }
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    Some(text)
}

fn find_lines(
    lines: &[&str],
    want: &[String],
    from: usize,
    same: impl Fn(&str, &str) -> bool,
) -> Option<usize> {
    (from..=lines.len().checked_sub(want.len())?)
        .find(|&at| want.iter().zip(&lines[at..]).all(|(w, l)| same(w, l)))
}

/// A patch as the edits aq knows, one a file: the tool's name and its
/// input. `read` gives a file's text, or `None` if there is no such file.
/// A file whose hunks cannot be placed comes as a `MultiEdit` of them, so
/// its card still shows what was asked. With `applied`, the patch has run
/// and a changed file's text is what `read` gives now: the same edit as
/// was shown before it ran, so the two are known as one.
pub fn patch_edits(
    patch: &str,
    cwd: &Path,
    applied: bool,
    read: impl Fn(&Path) -> Option<String>,
) -> Vec<(&'static str, Value)> {
    parse_patch(patch)
        .into_iter()
        .map(|file| {
            let path = cwd.join(&file.path);
            let write = |content: String| ("Write", json!({"file_path": path, "content": content}));
            match file.change {
                Change::Add(lines) => write(lines.join("\n") + "\n"),
                Change::Delete => write(String::new()),
                Change::Update(_) if applied => write(read(&path).unwrap_or_default()),
                Change::Update(hunks) => {
                    match read(&path).and_then(|text| apply_hunks(&text, &hunks)) {
                        Some(after) => write(after),
                        None => {
                            let edits: Vec<Value> = hunks
                                .iter()
                                .map(|h| {
                                    json!({
                                        "old_string": h.old.join("\n"),
                                        "new_string": h.new.join("\n"),
                                    })
                                })
                                .collect();
                            ("MultiEdit", json!({"file_path": path, "edits": edits}))
                        }
                    }
                }
            }
        })
        .collect()
}

/// The name Codex gives its patch tool in hooks.
pub const PATCH_TOOL: &str = "apply_patch";

/// The text of a `response_item` message line with `role`.
fn message_text<'a>(v: &'a Value, role: &str, part: &str) -> Option<&'a str> {
    let p = &v["payload"];
    if v["type"] != "response_item" || p["type"] != "message" || p["role"] != role {
        return None;
    }
    p["content"]
        .as_array()?
        .iter()
        .find(|b| b["type"] == part)
        .and_then(|b| b["text"].as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The prompt on a session-file line, if it is one you typed: Codex also
/// writes its instructions and notes as user messages, in tags or under a
/// heading.
pub fn prompt(v: &Value) -> Option<&str> {
    message_text(v, "user", "input_text")
        .filter(|t| !t.starts_with('<') && !t.starts_with("# AGENTS.md instructions"))
}

/// What Codex said on a session-file line.
fn reply(v: &Value) -> Option<&str> {
    message_text(v, "assistant", "output_text")
}

/// A tool call on a session-file line, as `name(what)`.
fn tool(v: &Value) -> Option<String> {
    let p = &v["payload"];
    if v["type"] != "response_item" {
        return None;
    }
    let (name, input) = match p["type"].as_str()? {
        "custom_tool_call" => (p["name"].as_str()?, p["input"].as_str().unwrap_or("")),
        "function_call" => (p["name"].as_str()?, p["arguments"].as_str().unwrap_or("")),
        _ => return None,
    };
    if input.contains("*** Begin Patch") {
        let files: Vec<String> = parse_patch(&input.replace("\\n", "\n"))
            .into_iter()
            .map(|f| f.path)
            .collect();
        return Some(format!("{PATCH_TOOL}({})", files.join(", ")));
    }
    // A shell command, as code (`cmd:"..."`) or as JSON (`"cmd":"..."`).
    let command = ["cmd:\"", "\"cmd\":\"", "\"command\":\""]
        .iter()
        .find_map(|key| input.split_once(key))
        .and_then(|(_, rest)| {
            serde_json::Deserializer::from_str(&format!("\"{rest}"))
                .into_iter::<String>()
                .next()?
                .ok()
        });
    Some(match command {
        Some(c) => {
            let first: String = c.lines().next().unwrap_or("").chars().take(120).collect();
            format!("Bash({first})")
        }
        None => name.to_string(),
    })
}

/// The prompts, replies and tool calls in `text`, the lines of a Codex
/// session file, oldest first.
pub fn conversation(text: &str) -> Vec<Said> {
    let mut out = Vec::new();
    for line in text.lines() {
        if !line.contains(r#""type":"response_item""#) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(t) = prompt(&v) {
            out.push(Said::User(t.to_string()));
        } else if let Some(t) = reply(&v) {
            out.push(Said::Claude(t.to_string()));
        } else if let Some(t) = tool(&v) {
            out.push(Said::Tool(t));
        }
    }
    out
}

/// The last thing Codex said in `text`, the lines of its session file.
pub fn last_said(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .filter(|l| l.contains(r#""role":"assistant""#))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| reply(&v).map(str::to_string))
}

/// Whether `path` is a Codex session file.
pub fn is_session_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
}

/// The session file of `session_id` under `~/.codex/sessions`, which keeps
/// them in a folder a day.
pub fn find(session_id: &str) -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("HOME")?).join(".codex/sessions");
    let end = format!("-{session_id}.jsonl");
    let sub = |dir: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        // The newest day first: a live session is a recent one.
        found.sort_by(|a, b| b.cmp(a));
        found
    };
    for year in sub(&root) {
        for month in sub(&year) {
            for day in sub(&month) {
                let file = sub(&day).into_iter().find(|f| {
                    f.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.ends_with(&end))
                });
                if file.is_some() {
                    return file;
                }
            }
        }
    }
    None
}

/// The model for short summaries: the first one Codex's own list calls
/// fast. `None` leaves Codex on its default model.
pub fn fast_model() -> Option<String> {
    let cache = PathBuf::from(std::env::var_os("HOME")?).join(".codex/models_cache.json");
    fast_model_in(&std::fs::read_to_string(cache).ok()?)
}

fn fast_model_in(cache: &str) -> Option<String> {
    let v: Value = serde_json::from_str(cache).ok()?;
    v["models"]
        .as_array()?
        .iter()
        .filter(|m| m["visibility"] == "list")
        .find(|m| {
            m["description"]
                .as_str()
                .is_some_and(|d| d.to_lowercase().starts_with("fast"))
        })
        .and_then(|m| m["slug"].as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "*** Begin Patch\n*** Update File: /w/a.txt\n@@\n-hello\n+HELLO\n world\n@@ fn main\n-  two\n+  2\n*** Add File: b.txt\n+one\n+two\n*** Delete File: /w/old.txt\n*** End Patch";

    #[test]
    fn a_patch_is_read_a_file_at_a_time() {
        let files = parse_patch(PATCH);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "/w/a.txt");
        let Change::Update(hunks) = &files[0].change else {
            panic!("an update");
        };
        assert_eq!(hunks[0].old, ["hello", "world"]);
        assert_eq!(hunks[0].new, ["HELLO", "world"]);
        assert_eq!(hunks[1].old, ["  two"]);
        assert_eq!(
            files[1].change,
            Change::Add(vec!["one".into(), "two".into()])
        );
        assert_eq!(files[2].change, Change::Delete);
    }

    #[test]
    fn a_patch_becomes_the_whole_new_text_of_each_file() {
        let read = |p: &Path| (p == Path::new("/w/a.txt")).then(|| "hello\nworld\n  two\n".into());
        // Once the patch has run, the file's own text is the edit.
        let after = |p: &Path| (p == Path::new("/w/a.txt")).then(|| "HELLO\nworld\n  2\n".into());
        assert_eq!(
            patch_edits(PATCH, Path::new("/w"), true, after),
            patch_edits(PATCH, Path::new("/w"), false, read)
        );
        let edits = patch_edits(PATCH, Path::new("/w"), false, read);
        assert_eq!(
            edits,
            [
                (
                    "Write",
                    json!({"file_path": "/w/a.txt", "content": "HELLO\nworld\n  2\n"})
                ),
                (
                    "Write",
                    json!({"file_path": "/w/b.txt", "content": "one\ntwo\n"})
                ),
                ("Write", json!({"file_path": "/w/old.txt", "content": ""})),
            ]
        );
    }

    #[test]
    fn hunks_that_cannot_be_placed_are_shown_as_they_were_asked() {
        let edits = patch_edits(PATCH, Path::new("/w"), false, |_| Some("other\n".into()));
        assert_eq!(edits[0].0, "MultiEdit");
        assert_eq!(edits[0].1["edits"][0]["old_string"], "hello\nworld");
        assert_eq!(edits[0].1["edits"][1]["new_string"], "  2");
    }

    #[test]
    fn hunks_go_in_order_and_forgive_indentation() {
        let hunk = |old: &[&str], new: &[&str]| Hunk {
            old: old.iter().map(|s| s.to_string()).collect(),
            new: new.iter().map(|s| s.to_string()).collect(),
        };
        // The second `x` is meant: the first hunk ends past the first.
        let text = "x\na\nx\n";
        let hunks = [hunk(&["a"], &["b"]), hunk(&["x"], &["y"])];
        assert_eq!(apply_hunks(text, &hunks).unwrap(), "x\nb\ny\n");
        let hunks = [hunk(&["a"], &["b"])];
        assert_eq!(apply_hunks("  a\n", &hunks).unwrap(), "b\n");
        assert_eq!(
            apply_hunks("a\n", &[hunk(&[], &["end"])]).unwrap(),
            "a\nend\n"
        );
        assert_eq!(apply_hunks("a\n", &[hunk(&["nope"], &[])]), None);
    }

    fn line(payload: Value) -> String {
        json!({"timestamp": "2026-11-30T11:08:50.000Z", "type": "response_item", "payload": payload})
            .to_string()
    }

    #[test]
    fn a_session_file_reads_as_prompts_replies_and_tool_calls() {
        let user = |t: &str| {
            line(
                json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": t}]}),
            )
        };
        let text = [
            user("# AGENTS.md instructions\n\nbe brief"),
            user("<environment_context>x</environment_context>"),
            user("fix the test"),
            line(json!({"type": "reasoning"})),
            line(
                json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "On it."}]}),
            ),
            line(
                json!({"type": "custom_tool_call", "name": "exec", "input": "const r = await tools.exec_command({cmd:\"cargo test\\nls\",\"workdir\":\"/w\"})"}),
            ),
            line(
                json!({"type": "custom_tool_call", "name": "exec", "input": "const patch = \"*** Begin Patch\\n*** Update File: /w/a.rs\\n@@\\n-a\\n+b\\n*** End Patch\""}),
            ),
            line(json!({"type": "function_call", "name": "update_plan", "arguments": "{}"})),
            line(
                json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Done."}]}),
            ),
        ]
        .join("\n");
        assert_eq!(
            conversation(&text),
            [
                Said::User("fix the test".into()),
                Said::Claude("On it.".into()),
                Said::Tool("Bash(cargo test)".into()),
                Said::Tool("apply_patch(/w/a.rs)".into()),
                Said::Tool("update_plan".into()),
                Said::Claude("Done.".into()),
            ]
        );
        assert_eq!(last_said(&text), Some("Done.".into()));
    }

    #[test]
    fn the_fast_model_is_the_first_listed_one_called_fast() {
        let cache = r#"{"models":[
            {"slug":"hidden","description":"Fast and cheap.","visibility":"hide"},
            {"slug":"big","description":"For complex work.","visibility":"list"},
            {"slug":"luna","description":"Fast and affordable model.","visibility":"list"},
            {"slug":"old-luna","description":"Fast legacy model.","visibility":"list"}]}"#;
        assert_eq!(fast_model_in(cache), Some("luna".into()));
        assert_eq!(fast_model_in("{}"), None);
    }

    #[test]
    fn a_session_file_is_known_by_its_name() {
        assert!(is_session_file(Path::new(
            "/h/.codex/sessions/2026/11/30/rollout-2026-11-30T11-07-49-01a2.jsonl"
        )));
        assert!(!is_session_file(Path::new(
            "/h/.claude/projects/p/01a2.jsonl"
        )));
    }
}
