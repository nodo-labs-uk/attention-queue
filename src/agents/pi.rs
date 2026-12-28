//! What is pi's own: the fields its aq extension sends, its tools and its
//! session files. Written from pi's extension and session-format docs.

use std::path::Path;

use serde_json::{Value, json};

use crate::transcript::Said;

/// The extension `aq setup` puts in pi's extensions folder. It hands each
/// of pi's events to `aq hook ... --agent pi`.
pub const EXTENSION: &str = include_str!("../../contrib/pi-extension.ts");

/// A hook's input, as aq's extension sends it, with the names Claude Code
/// gives the same fields, which are the ones aq reads.
pub fn hook_input(input: &Value) -> Value {
    let cwd = input["cwd"].as_str().unwrap_or_default();
    let (tool_name, tool_input) = tool(
        input["toolName"].as_str().unwrap_or_default(),
        input.get("input").unwrap_or(&Value::Null),
        Path::new(cwd),
    );
    json!({
        "session_id": input["sessionId"],
        "transcript_path": input["sessionFile"],
        "cwd": cwd,
        "tool_name": tool_name,
        "tool_use_id": input["toolCallId"],
        "tool_input": tool_input,
    })
}

/// A tool call under the name and with the input Claude Code gives the same
/// thing. Pi takes paths relative to the session's folder; aq wants them
/// whole. A tool aq has no card for keeps its own name and input.
fn tool(name: &str, args: &Value, cwd: &Path) -> (String, Value) {
    let path = || {
        let p = args["path"].as_str().unwrap_or_default();
        Value::from(cwd.join(p).to_string_lossy().into_owned())
    };
    let replace = |e: &Value| json!({"old_string": e["oldText"], "new_string": e["newText"]});
    match name {
        "bash" => ("Bash".into(), json!({"command": args["command"]})),
        "write" => (
            "Write".into(),
            json!({"file_path": path(), "content": args["content"]}),
        ),
        "edit" => {
            // An older call gives one replacement at the top level.
            let edits: Vec<Value> = match args["edits"].as_array() {
                Some(edits) => edits.iter().map(replace).collect(),
                None => vec![replace(args)],
            };
            if let [one] = edits.as_slice() {
                let mut edit = one.clone();
                edit["file_path"] = path();
                edit["replace_all"] = false.into();
                ("Edit".into(), edit)
            } else {
                (
                    "MultiEdit".into(),
                    json!({"file_path": path(), "edits": edits}),
                )
            }
        }
        _ => (name.to_string(), args.clone()),
    }
}

/// Whether `path` is a pi session file. Pi keeps a folder for each working
/// directory, named after it with `--` at each end, under
/// `~/.pi/agent/sessions`.
pub fn is_session_file(path: &Path) -> bool {
    let folder = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let in_pi = path.components().any(|c| c.as_os_str() == ".pi");
    in_pi || (folder.len() > 4 && folder.starts_with("--") && folder.ends_with("--"))
}

/// A message's text: a string, or its text blocks joined.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.trim().to_string(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// The message on a session file's line, if it holds one with `role`.
fn message<'a>(v: &'a Value, role: &str) -> Option<&'a Value> {
    (v["type"] == "message" && v["message"]["role"] == role).then(|| &v["message"])
}

/// The prompt on a session file's line, if it is one.
pub fn prompt(v: &Value) -> Option<String> {
    message(v, "user")
        .map(|m| text_of(&m["content"]))
        .filter(|t| !t.is_empty())
}

/// What the agent said on a session file's line.
fn reply(v: &Value) -> Option<String> {
    message(v, "assistant")
        .map(|m| text_of(&m["content"]))
        .filter(|t| !t.is_empty())
}

/// The prompts, replies and tool calls in `text`, the lines of a pi
/// session file, oldest first. Pi keeps a tree of branches in one file;
/// the lines are read in the order written, which is the branch in use
/// unless you went back with `/tree`.
pub fn conversation(text: &str) -> Vec<Said> {
    let mut out = Vec::new();
    for v in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        if let Some(t) = prompt(&v) {
            out.push(Said::User(t));
            continue;
        }
        let Some(m) = message(&v, "assistant") else {
            continue;
        };
        for block in m["content"].as_array().into_iter().flatten() {
            match block["type"].as_str() {
                Some("text") => {
                    if let Some(t) = block["text"]
                        .as_str()
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                    {
                        out.push(Said::Claude(t.to_string()));
                    }
                }
                Some("toolCall") => {
                    let (name, input) = tool(
                        block["name"].as_str().unwrap_or("tool"),
                        &block["arguments"],
                        Path::new(""),
                    );
                    let what = ["command", "file_path"]
                        .iter()
                        .find_map(|k| input[*k].as_str())
                        .and_then(|s| s.lines().next())
                        .unwrap_or("");
                    out.push(Said::Tool(if what.is_empty() {
                        name
                    } else {
                        format!("{name}({})", what.chars().take(120).collect::<String>())
                    }));
                }
                _ => {}
            }
        }
    }
    out
}

/// The provider and the model of the last reply in `text`, the lines of its
/// session file.
pub fn last_model(text: &str) -> Option<(String, String)> {
    text.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| {
            let m = message(&v, "assistant")?;
            let field = |k: &str| m[k].as_str().unwrap_or_default().to_string();
            Some((field("provider"), field("model")))
        })
}

/// The last thing the agent said in `text`, the lines of its session file.
pub fn last_said(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| reply(&v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hooks_fields_are_given_claudes_names() {
        let input = json!({
            "sessionId": "p1",
            "sessionFile": "/h/.pi/agent/sessions/--w--/2026_p1.jsonl",
            "cwd": "/w",
            "toolName": "bash",
            "toolCallId": "call_1",
            "input": {"command": "npm test", "timeout": 30},
        });
        let v = hook_input(&input);
        assert_eq!(v["session_id"], "p1");
        assert_eq!(v["transcript_path"], input["sessionFile"]);
        assert_eq!(v["cwd"], "/w");
        assert_eq!(v["tool_name"], "Bash");
        assert_eq!(v["tool_input"], json!({"command": "npm test"}));
        assert_eq!(v["tool_use_id"], "call_1");
        // An event with no tool call still names its session and folder.
        let v = hook_input(&json!({"sessionId": "p1", "cwd": "/w"}));
        assert_eq!((&v["session_id"], &v["cwd"]), (&json!("p1"), &json!("/w")));
    }

    #[test]
    fn its_edit_tools_become_the_edits_aq_knows() {
        let cwd = Path::new("/w");
        let (name, input) = tool(
            "edit",
            &json!({"path": "src/a.rs", "edits": [{"oldText": "one", "newText": "two"}]}),
            cwd,
        );
        assert_eq!(name, "Edit");
        assert_eq!(
            input,
            json!({"file_path": "/w/src/a.rs", "old_string": "one", "new_string": "two", "replace_all": false})
        );
        let (name, input) = tool(
            "edit",
            &json!({"path": "/abs/a.rs", "edits": [
                {"oldText": "a", "newText": "b"}, {"oldText": "c", "newText": "d"}]}),
            cwd,
        );
        assert_eq!(name, "MultiEdit");
        assert_eq!(input["file_path"], "/abs/a.rs");
        assert_eq!(
            input["edits"][1],
            json!({"old_string": "c", "new_string": "d"})
        );
        let (name, input) = tool(
            "edit",
            &json!({"path": "a.rs", "oldText": "x", "newText": "y"}),
            cwd,
        );
        assert_eq!((name.as_str(), &input["new_string"]), ("Edit", &json!("y")));
        let (name, input) = tool("write", &json!({"path": "n.rs", "content": "hi\n"}), cwd);
        assert_eq!(
            (name.as_str(), &input["file_path"], &input["content"]),
            ("Write", &json!("/w/n.rs"), &json!("hi\n"))
        );
        assert_eq!(tool("read", &json!({"path": "a.rs"}), cwd).0, "read");
    }

    #[test]
    fn session_files_are_told_from_other_transcripts() {
        assert!(is_session_file(Path::new(
            "/h/.pi/agent/sessions/--h-w--/2026-12-14T10-00-00_p1.jsonl"
        )));
        assert!(is_session_file(Path::new("/mine/--h-w--/2026_p1.jsonl")));
        assert!(!is_session_file(Path::new(
            "/h/.claude/projects/-h-w/s1.jsonl"
        )));
    }

    #[test]
    fn a_session_file_reads_as_prompts_replies_and_tool_calls() {
        let text = [
            json!({"type": "session", "version": 3, "id": "p1", "cwd": "/w"}),
            json!({"type": "message", "id": "a", "message": {"role": "system", "content": ""}}),
            json!({"type": "message", "id": "b", "timestamp": "2026-12-14T10:00:00.000Z",
                "message": {"role": "user", "content": "run the tests"}}),
            json!({"type": "message", "id": "c", "message": {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "hmm"},
                {"type": "text", "text": "Running them."},
                {"type": "toolCall", "id": "t1", "name": "bash", "arguments": {"command": "cargo test"}}]}}),
            json!({"type": "message", "id": "d", "message": {"role": "toolResult", "toolCallId": "t1",
                "content": [{"type": "text", "text": "ok"}]}}),
            json!({"type": "message", "id": "e", "message": {"role": "assistant", "content": [
                {"type": "toolCall", "id": "t2", "name": "read", "arguments": {"path": "a.rs"}}]}}),
            json!({"type": "message", "id": "f", "message": {"role": "assistant", "content": [
                {"type": "text", "text": "All pass."}]}}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            conversation(&text),
            [
                Said::User("run the tests".into()),
                Said::Claude("Running them.".into()),
                Said::Tool("Bash(cargo test)".into()),
                Said::Tool("read".into()),
                Said::Claude("All pass.".into()),
            ]
        );
        assert_eq!(last_said(&text), Some("All pass.".into()));
        let user: Value = serde_json::from_str(text.lines().nth(2).unwrap()).unwrap();
        assert_eq!(prompt(&user).as_deref(), Some("run the tests"));
    }
}
