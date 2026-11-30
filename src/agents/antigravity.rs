//! What is the Antigravity CLI's own: its hook fields, its tools and its
//! transcripts. Written from its hooks reference and from transcripts
//! others have published; the transcript's format is not documented.

use std::path::Path;

use serde_json::{Value, json};

use crate::transcript::Said;

/// A hook's input with the names Claude Code gives the same fields, which
/// are the ones aq reads.
pub fn hook_input(input: &Value) -> Value {
    let call = &input["toolCall"];
    let cwd = call["args"]["Cwd"]
        .as_str()
        .or_else(|| input["workspacePaths"][0].as_str())
        .unwrap_or_default();
    let (tool_name, tool_input) = tool(
        call["name"].as_str().unwrap_or_default(),
        call.get("args").unwrap_or(&Value::Null),
    );
    json!({
        "session_id": input["conversationId"],
        "transcript_path": input["transcriptPath"],
        "cwd": cwd,
        "tool_name": tool_name,
        "tool_use_id": input["stepIdx"].as_u64().map(|i| i.to_string()).unwrap_or_default(),
        "tool_input": tool_input,
    })
}

/// A tool call under the name and with the input Claude Code gives the same
/// thing. A tool aq has no card for keeps its own name and input.
fn tool(name: &str, args: &Value) -> (String, Value) {
    let replace = |chunk: &Value| {
        json!({
            "old_string": chunk["TargetContent"],
            "new_string": chunk["ReplacementContent"],
            "replace_all": chunk["AllowMultiple"].as_bool().unwrap_or(false),
        })
    };
    match name {
        "run_command" => (
            "Bash".into(),
            json!({"command": args["CommandLine"], "description": args["Description"]}),
        ),
        "write_to_file" => (
            "Write".into(),
            json!({"file_path": args["TargetFile"], "content": args["CodeContent"]}),
        ),
        "replace_file_content" => {
            let mut edit = replace(args);
            edit["file_path"] = args["TargetFile"].clone();
            ("Edit".into(), edit)
        }
        "multi_replace_file_content" => {
            let edits: Vec<Value> = args["ReplacementChunks"]
                .as_array()
                .map(|chunks| chunks.iter().map(replace).collect())
                .unwrap_or_default();
            (
                "MultiEdit".into(),
                json!({"file_path": args["TargetFile"], "edits": edits}),
            )
        }
        _ => (name.to_string(), args.clone()),
    }
}

/// Whether `path` is an Antigravity transcript: it keeps them under
/// `brain/<conversation>/.system_generated/logs`.
pub fn is_transcript(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str() == ".system_generated")
}

/// The prompt on a transcript line, if it is one.
pub fn prompt(v: &Value) -> Option<&str> {
    (v["type"] == "USER_INPUT")
        .then(|| v["content"].as_str())
        .flatten()
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// What the agent said on a transcript line.
fn reply(v: &Value) -> Option<&str> {
    (v["type"] == "PLANNER_RESPONSE")
        .then(|| v["content"].as_str())
        .flatten()
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The prompts, replies and tool calls in `text`, the lines of an
/// Antigravity transcript, oldest first.
pub fn conversation(text: &str) -> Vec<Said> {
    let mut out = Vec::new();
    for v in text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        if let Some(t) = prompt(&v) {
            out.push(Said::User(t.to_string()));
            continue;
        }
        if let Some(t) = reply(&v) {
            out.push(Said::Claude(t.to_string()));
        }
        for call in v["tool_calls"].as_array().into_iter().flatten() {
            let name = call["name"].as_str().unwrap_or("tool");
            // The short transcript keeps a call's arguments as one string.
            let args = match &call["args"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                other => other.clone(),
            };
            let (name, input) = tool(name, &args);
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
    }
    out
}

/// The last thing the agent said in `text`, the lines of its transcript.
pub fn last_said(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find_map(|v| reply(&v).map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hooks_fields_are_given_claudes_names() {
        let input = json!({
            "conversationId": "c1",
            "workspacePaths": ["/w"],
            "transcriptPath": "/h/.gemini/antigravity-cli/brain/c1/.system_generated/logs/transcript.jsonl",
            "stepIdx": 4,
            "toolCall": {"name": "run_command", "args": {"CommandLine": "npm test", "Cwd": "/w/app"}},
        });
        let v = hook_input(&input);
        assert_eq!(v["session_id"], "c1");
        assert_eq!(v["cwd"], "/w/app");
        assert_eq!(v["tool_name"], "Bash");
        assert_eq!(v["tool_input"]["command"], "npm test");
        assert_eq!(v["tool_use_id"], "4");
        // An event with no tool call still names its session and folder.
        let v = hook_input(&json!({"conversationId": "c1", "workspacePaths": ["/w"]}));
        assert_eq!((&v["session_id"], &v["cwd"]), (&json!("c1"), &json!("/w")));
    }

    #[test]
    fn its_edit_tools_become_the_edits_aq_knows() {
        let (name, input) = tool(
            "replace_file_content",
            &json!({"TargetFile": "/w/a.rs", "TargetContent": "one", "ReplacementContent": "two", "AllowMultiple": true}),
        );
        assert_eq!(name, "Edit");
        assert_eq!(
            input,
            json!({"file_path": "/w/a.rs", "old_string": "one", "new_string": "two", "replace_all": true})
        );
        let (name, input) = tool(
            "multi_replace_file_content",
            &json!({"TargetFile": "/w/a.rs", "ReplacementChunks": [{"TargetContent": "a", "ReplacementContent": "b"}]}),
        );
        assert_eq!(name, "MultiEdit");
        assert_eq!(input["edits"][0]["new_string"], "b");
        let (name, input) = tool(
            "write_to_file",
            &json!({"TargetFile": "/w/n.rs", "CodeContent": "hi\n"}),
        );
        assert_eq!(
            (name.as_str(), &input["content"]),
            ("Write", &json!("hi\n"))
        );
        assert_eq!(
            tool("list_dir", &json!({"DirectoryPath": "/w"})).0,
            "list_dir"
        );
    }

    #[test]
    fn a_transcript_reads_as_prompts_replies_and_tool_calls() {
        let text = [
            json!({"step_index": 0, "type": "USER_INPUT", "content": "run the tests", "created_at": "2026-11-30T10:00:00Z"}),
            json!({"step_index": 1, "source": "MODEL", "type": "PLANNER_RESPONSE", "content": "Running them.",
                "tool_calls": [{"name": "run_command", "args": {"CommandLine": "go test ./...", "Cwd": "/w"}}]}),
            json!({"step_index": 2, "type": "RUN_COMMAND", "content": "ok"}),
            json!({"step_index": 3, "type": "PLANNER_RESPONSE", "content": "",
                "tool_calls": [{"name": "view_file", "args": "{\"AbsolutePath\":\"/w/a.go\"}"}]}),
            json!({"step_index": 4, "type": "PLANNER_RESPONSE", "content": "All pass."}),
        ]
        .map(|v| v.to_string())
        .join("\n");
        assert_eq!(
            conversation(&text),
            [
                Said::User("run the tests".into()),
                Said::Claude("Running them.".into()),
                Said::Tool("Bash(go test ./...)".into()),
                Said::Tool("view_file".into()),
                Said::Claude("All pass.".into()),
            ]
        );
        assert_eq!(last_said(&text), Some("All pass.".into()));
    }
}
