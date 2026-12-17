//! `aq setup`: adds aq's hooks to the settings of each agent installed.
//! Nothing is written before it has been shown, and the file as it was is
//! kept beside the new one.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

use crate::model::AgentKind;

const CLAUDE_HOOKS: &str = include_str!("../contrib/settings-hooks.json");
const CODEX_HOOKS: &str = include_str!("../contrib/codex-hooks.json");
const ANTIGRAVITY_HOOKS: &str = include_str!("../contrib/antigravity-hooks.json");

/// The name aq's hooks have in Antigravity's file, which names each set.
const ANTIGRAVITY_SET: &str = "aq";

/// What to add to one agent's file so that it has all of aq's hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub agent: AgentKind,
    pub file: PathBuf,
    /// The hooks to add, a line each, for showing.
    pub adds: Vec<String>,
    /// The whole file with them added.
    contents: String,
}

/// The file `agent` reads its hooks from, under `home`.
pub fn hooks_file(agent: AgentKind, home: &Path) -> PathBuf {
    home.join(match agent {
        AgentKind::Claude => ".claude/settings.json",
        AgentKind::Codex => ".codex/hooks.json",
        AgentKind::Antigravity => ".gemini/config/hooks.json",
        AgentKind::Pi => ".pi/agent/extensions/aq.ts",
    })
}

/// A plan for each agent `installed` says is there and whose file lacks
/// some of aq's hooks. A file that cannot be read as JSON is an error for
/// that agent: aq does not write over what it cannot read.
pub fn plans(home: &Path, installed: impl Fn(&str) -> bool) -> Vec<Result<Plan>> {
    AgentKind::ALL
        .into_iter()
        .filter(|agent| installed(agent.program()))
        .filter_map(|agent| {
            let file = hooks_file(agent, home);
            let text = match std::fs::read_to_string(&file) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Some(Err(e).context(format!("reading {}", file.display()))),
            };
            plan(agent, file, &text).transpose()
        })
        .collect()
}

/// The plan for `agent`, whose `file` holds `text` now; `None` when it has
/// every hook already.
pub fn plan(agent: AgentKind, file: PathBuf, text: &str) -> Result<Option<Plan>> {
    // pi takes an extension; the others a JSON file of hooks.
    match agent {
        AgentKind::Pi => return Ok(pi_plan(file, text)),
        AgentKind::Claude | AgentKind::Codex | AgentKind::Antigravity => {}
    }
    let mut merged: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(text).with_context(|| format!("{} is not JSON", file.display()))?
    };
    let Some(root) = merged.as_object_mut() else {
        bail!("{} does not hold a JSON object", file.display());
    };
    let adds = match agent {
        AgentKind::Antigravity => add_set(root, &template(ANTIGRAVITY_HOOKS)),
        AgentKind::Claude => add_events(root, &template(CLAUDE_HOOKS), &file)?,
        AgentKind::Codex => add_events(root, &template(CODEX_HOOKS), &file)?,
        AgentKind::Pi => unreachable!("pi's plan is made above"),
    };
    let mut contents = serde_json::to_string_pretty(&merged).context("writing the hooks")?;
    contents.push('\n');
    Ok((!adds.is_empty()).then_some(Plan {
        agent,
        file,
        adds,
        contents,
    }))
}

/// Pi's plan: aq's extension is a file of its own, written whole unless
/// `text`, what the file holds now, is that same extension.
fn pi_plan(file: PathBuf, text: &str) -> Option<Plan> {
    let extension = crate::agents::pi::EXTENSION;
    (text != extension).then(|| Plan {
        agent: AgentKind::Pi,
        file,
        adds: vec![
            "an extension that runs aq hook start, prompt, stop and end --agent pi".into(),
            "and aq hook pre-tool and post-tool --agent pi on bash, edit and write".into(),
        ],
        contents: extension.to_string(),
    })
}

fn template(text: &str) -> Value {
    serde_json::from_str(text).expect("aq's own hook files are JSON")
}

/// Adds Antigravity's named set of hooks unless one of that name is there.
fn add_set(root: &mut Map<String, Value>, template: &Value) -> Vec<String> {
    if root.contains_key(ANTIGRAVITY_SET) {
        return Vec::new();
    }
    let set = template[ANTIGRAVITY_SET].clone();
    let adds = set
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(event, entries)| {
            entries
                .as_array()
                .into_iter()
                .flatten()
                .map(move |e| describe(event, e))
        })
        .collect();
    root.insert(ANTIGRAVITY_SET.into(), set);
    adds
}

/// Adds each of the template's entries, an event at a time, unless the
/// event already has one with the same matcher that runs the same hook of
/// aq's (wherever its `aq` is installed).
fn add_events(root: &mut Map<String, Value>, template: &Value, file: &Path) -> Result<Vec<String>> {
    let odd = || {
        format!(
            "the hooks in {} are not in the form aq knows",
            file.display()
        )
    };
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .with_context(odd)?;
    let mut adds = Vec::new();
    for (event, entries) in template["hooks"].as_object().into_iter().flatten() {
        let have = hooks
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .with_context(odd)?;
        for entry in entries.as_array().into_iter().flatten() {
            let there = have.iter().any(|h| {
                h.get("matcher") == entry.get("matcher")
                    && commands(h).any(|c| aq_hook(c).is_some() && aq_hook(c) == entry_hook(entry))
            });
            if !there {
                adds.push(describe(event, entry));
                have.push(entry.clone());
            }
        }
    }
    Ok(adds)
}

/// The commands an entry of an event runs.
fn commands(entry: &Value) -> impl Iterator<Item = &str> {
    let own = entry["command"].as_str();
    let nested = entry["hooks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| h["command"].as_str());
    own.into_iter().chain(nested)
}

/// Which of aq's hooks `command` runs: the word after `hook`, where the
/// word before it is `aq`, bare, by its path, or in quotes.
fn aq_hook(command: &str) -> Option<&str> {
    let words: Vec<&str> = command.split_whitespace().collect();
    words.windows(3).find_map(|w| {
        let program = w[0].trim_matches(['"', '\'']);
        let is_aq = Path::new(program).file_name() == Some("aq".as_ref());
        (is_aq && w[1] == "hook").then_some(w[2].trim_end_matches(';'))
    })
}

fn entry_hook(entry: &Value) -> Option<&str> {
    commands(entry).find_map(aq_hook)
}

/// One hook to add, as a line: its event, what it matches, its command.
fn describe(event: &str, entry: &Value) -> String {
    let command = commands(entry).next().unwrap_or_default();
    match entry["matcher"].as_str() {
        Some(matcher) => format!("{event} on {matcher}: {command}"),
        None => format!("{event}: {command}"),
    }
}

/// Where the file as it was is kept when `plan` is written.
pub fn backup_of(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".before-aq");
    name.into()
}

/// Writes `plan`'s file, keeping the one there as `backup_of` names it.
pub fn write(plan: &Plan) -> Result<()> {
    if plan.file.exists() {
        let backup = backup_of(&plan.file);
        std::fs::copy(&plan.file, &backup)
            .with_context(|| format!("copying {} to {}", plan.file.display(), backup.display()))?;
    }
    crate::config::write_atomic(&plan.file, plan.contents.as_bytes())
}

/// What to do after `agent`'s hooks were added, so that they run.
pub fn next_step(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Claude => "Restart the Claude Code sessions that are running.",
        AgentKind::Codex => "Codex asks you to trust the new hooks when it next starts.",
        AgentKind::Antigravity => "Run /hooks in a session to check that they loaded.",
        AgentKind::Pi => "Run /reload in the pi sessions that are running.",
    }
}

/// The lines that show `plan` before it is written.
pub fn shown(plan: &Plan) -> Vec<String> {
    let mut lines = vec![format!(
        "{}: {} more in {}",
        plan.agent.product(),
        plan.adds.len(),
        plan.file.display()
    )];
    lines.extend(plan.adds.iter().map(|a| format!("  {a}")));
    lines
}

/// `aq setup`: shows what each installed agent lacks, asks with `confirm`
/// unless `yes`, and writes. Returns what to print.
pub fn run(
    home: &Path,
    installed: impl Fn(&str) -> bool,
    yes: bool,
    confirm: impl FnOnce(&[String]) -> bool,
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut todo = Vec::new();
    for plan in plans(home, installed) {
        match plan {
            Ok(plan) => todo.push(plan),
            Err(e) => out.push(format!("Skipped: {e:#}")),
        }
    }
    if todo.is_empty() {
        out.push("aq's hooks are in place for every agent installed.".into());
        return Ok(out);
    }
    let lines: Vec<String> = todo.iter().flat_map(shown).collect();
    if !yes && !confirm(&lines) {
        out.push("Nothing was written.".into());
        return Ok(out);
    }
    if yes {
        out.extend(lines);
    }
    for plan in &todo {
        write(plan)?;
        out.push(format!(
            "Wrote {} (the old one is {}). {}",
            plan.file.display(),
            backup_of(&plan.file).display(),
            next_step(plan.agent)
        ));
    }
    Ok(out)
}

/// Claude Code rules that let it push and merge without asking itself, so
/// aq's check of risky actions is the one that asks.
pub const PUSH_RULES: [&str; 2] = ["Bash(git push:*)", "Bash(gh pr merge:*)"];

/// Claude Code's settings `text` with each of `PUSH_RULES` that it lacks
/// added to `permissions.allow`, and the rules added; `None` when it has
/// them all.
fn with_push_rules(text: &str, file: &Path) -> Result<Option<(Vec<&'static str>, Value)>> {
    let mut merged: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        serde_json::from_str(text).with_context(|| format!("{} is not JSON", file.display()))?
    };
    let odd = || {
        format!(
            "the permissions in {} are not in the form aq knows",
            file.display()
        )
    };
    let allow = merged
        .as_object_mut()
        .with_context(odd)?
        .entry("permissions")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .with_context(odd)?
        .entry("allow")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .with_context(odd)?;
    let missing: Vec<&str> = PUSH_RULES
        .into_iter()
        .filter(|rule| !allow.iter().any(|r| r.as_str() == Some(rule)))
        .collect();
    allow.extend(missing.iter().map(|r| Value::from(*r)));
    Ok((!missing.is_empty()).then_some((missing, merged)))
}

/// The second question of `aq setup`, for Claude Code only: whether to let
/// it push and merge without its own prompt. It is asked with `confirm`
/// and never assumed, so `--yes` leaves it out. Returns what to print.
pub fn offer_push_rules(
    home: &Path,
    installed: impl Fn(&str) -> bool,
    yes: bool,
    confirm: impl FnOnce(&[String]) -> bool,
) -> Result<Vec<String>> {
    if yes || !installed(AgentKind::Claude.program()) {
        return Ok(Vec::new());
    }
    let file = hooks_file(AgentKind::Claude, home);
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).context(format!("reading {}", file.display())),
    };
    let Some((rules, merged)) = with_push_rules(&text, &file)? else {
        return Ok(Vec::new());
    };
    let mut lines = vec![format!(
        "Claude Code asks before each git push and gh pr merge, even one aq has let through. aq can add these rules to {}:",
        file.display()
    )];
    lines.extend(rules.iter().map(|r| format!("  allow {r}")));
    lines.push(
        "While aq runs, it still holds force pushes, pushes and merges to main, and other people's PRs. \
         When aq is not running, nothing asks about any push or merge."
            .into(),
    );
    if !confirm(&lines) {
        return Ok(vec![
            "Claude Code keeps asking about pushes and merges.".into(),
        ]);
    }
    let mut text = serde_json::to_string_pretty(&merged).context("writing the rules")?;
    text.push('\n');
    crate::config::write_atomic(&file, text.as_bytes())?;
    Ok(vec![format!(
        "Added {} to {}. Claude Code sessions pick them up when they restart.",
        rules.join(" and "),
        file.display()
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(plan: &Plan) -> Value {
        serde_json::from_str(&plan.contents).unwrap()
    }

    fn codex(text: &str) -> Option<Plan> {
        plan(AgentKind::Codex, "/h/.codex/hooks.json".into(), text).unwrap()
    }

    #[test]
    fn an_empty_file_gets_every_hook() {
        let plan = codex("").unwrap();
        assert_eq!(plan.adds.len(), 8);
        assert!(
            plan.adds
                .contains(&"SessionStart: aq hook start --agent codex".to_string())
        );
        assert_eq!(merged(&plan), template(CODEX_HOOKS));
    }

    #[test]
    fn hooks_of_your_own_are_kept_and_aqs_are_added_once() {
        let own = r#"{"model": "x", "hooks": {"PreToolUse": [
            {"hooks": [{"type": "command", "command": "/bin/ta hook codex"}]}]}}"#;
        let plan = codex(own).unwrap();
        let merged = merged(&plan);
        assert_eq!(merged["model"], "x");
        let pre = merged["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0]["hooks"][0]["command"], "/bin/ta hook codex");
        // Written back and read again, there is nothing more to add.
        let again = serde_json::to_string(&merged).unwrap();
        assert_eq!(codex(&again), None);
        // Nor when aq is named by its full path.
        let by_path = again.replace("\"aq hook", "\"/home/a/.cargo/bin/aq hook");
        assert_eq!(codex(&by_path), None);
        // Nor when the path is quoted, inside a line of shell.
        let quoted = again.replace(
            "\"aq hook",
            r#""if [ -x \"/h/aq\" ]; then exec \"/h/aq\" hook"#,
        );
        assert!(quoted.contains(r#"exec \"/h/aq\" hook start"#));
        assert_eq!(codex(&quoted), None);
        // Another program's hook of the same name is not aq's.
        assert_eq!(aq_hook("/bin/ta hook start"), None);
        assert_eq!(aq_hook("faq hook start"), None);
        assert_eq!(
            aq_hook("exec \"/h/aq\" hook post-tool; fi"),
            Some("post-tool")
        );
    }

    #[test]
    fn only_the_missing_hooks_are_added() {
        let mut have = template(CODEX_HOOKS);
        have["hooks"].as_object_mut().unwrap().remove("Stop");
        let plan = codex(&have.to_string()).unwrap();
        assert_eq!(plan.adds, ["Stop: aq hook stop --agent codex"]);
    }

    #[test]
    fn claudes_two_pre_tool_hooks_differ_by_what_they_match() {
        let plan = plan(AgentKind::Claude, "/h/.claude/settings.json".into(), "{}")
            .unwrap()
            .unwrap();
        assert_eq!(
            merged(&plan)["hooks"]["PreToolUse"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(
            plan.adds
                .iter()
                .any(|a| a.starts_with("PreToolUse on Bash"))
        );
    }

    #[test]
    fn antigravity_gets_a_set_of_its_own_once() {
        let file = PathBuf::from("/h/.gemini/config/hooks.json");
        let own = r#"{"lint": {"PostToolUse": []}}"#;
        let plan = plan(AgentKind::Antigravity, file.clone(), own)
            .unwrap()
            .unwrap();
        let merged = merged(&plan);
        assert!(merged["lint"].is_object() && merged["aq"].is_object());
        assert!(
            plan.adds
                .contains(&"Stop: aq hook stop --agent antigravity".to_string())
        );
        let again = merged.to_string();
        assert_eq!(
            super::plan(AgentKind::Antigravity, file, &again).unwrap(),
            None
        );
    }

    #[test]
    fn pi_gets_aqs_extension_until_it_has_this_one() {
        let file = PathBuf::from("/h/.pi/agent/extensions/aq.ts");
        let plan = plan(AgentKind::Pi, file.clone(), "").unwrap().unwrap();
        assert_eq!(plan.contents, crate::agents::pi::EXTENSION);
        assert_eq!(
            super::plan(AgentKind::Pi, file.clone(), &plan.contents).unwrap(),
            None
        );
        // An older aq's extension is replaced.
        assert!(
            super::plan(AgentKind::Pi, file, "// old")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_file_aq_cannot_read_is_never_written_over() {
        assert!(plan(AgentKind::Codex, "/h/x".into(), "not json").is_err());
        assert!(plan(AgentKind::Codex, "/h/x".into(), "[]").is_err());
        assert!(plan(AgentKind::Codex, "/h/x".into(), r#"{"hooks": []}"#).is_err());
    }

    #[test]
    fn setup_asks_first_and_keeps_the_old_file() {
        let home = tempfile::tempdir().unwrap();
        let file = hooks_file(AgentKind::Codex, home.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"hooks": {}}"#).unwrap();
        let only_codex = |program: &str| program == "codex";
        // No: nothing changes.
        let out = run(home.path(), only_codex, false, |lines| {
            assert!(lines[0].starts_with("Codex: 8 more in "));
            false
        })
        .unwrap();
        assert_eq!(out, ["Nothing was written."]);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"hooks": {}}"#);
        // Yes: written, with the old file beside it.
        let out = run(home.path(), only_codex, false, |_| true).unwrap();
        assert!(out[0].starts_with("Wrote ") && out[0].contains("trust the new hooks"));
        assert_eq!(
            std::fs::read_to_string(backup_of(&file)).unwrap(),
            r#"{"hooks": {}}"#
        );
        let out = run(home.path(), only_codex, false, |_| panic!("nothing to ask")).unwrap();
        assert_eq!(out, ["aq's hooks are in place for every agent installed."]);
        // An agent that is not installed is left alone.
        assert!(!hooks_file(AgentKind::Claude, home.path()).exists());
    }

    #[test]
    fn push_rules_are_offered_once_and_never_with_yes() {
        let home = tempfile::tempdir().unwrap();
        let file = hooks_file(AgentKind::Claude, home.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            &file,
            r#"{"permissions": {"allow": ["Bash(ls:*)"]}, "model": "x"}"#,
        )
        .unwrap();
        let claude = |p: &str| p == "claude";
        assert!(
            offer_push_rules(home.path(), claude, true, |_| panic!("asked"))
                .unwrap()
                .is_empty()
        );
        let no = offer_push_rules(home.path(), claude, false, |_| false).unwrap();
        assert_eq!(no, ["Claude Code keeps asking about pushes and merges."]);
        let mut asked = Vec::new();
        offer_push_rules(home.path(), claude, false, |lines| {
            asked = lines.to_vec();
            true
        })
        .unwrap();
        assert!(
            asked.iter().any(|l| l.contains("nothing asks")),
            "{asked:?}"
        );
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(v["model"], "x");
        assert_eq!(
            v["permissions"]["allow"],
            serde_json::json!(["Bash(ls:*)", "Bash(git push:*)", "Bash(gh pr merge:*)"])
        );
        let again = offer_push_rules(home.path(), claude, false, |_| panic!("asked again"));
        assert!(again.unwrap().is_empty());
        let none = offer_push_rules(home.path(), |_| false, false, |_| panic!("no Claude"));
        assert!(none.unwrap().is_empty());
    }
}
