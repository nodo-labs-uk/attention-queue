use std::path::Path;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use candidate::Action;
use facts::{Facts, Me, Runner};
use rules::Decision;

pub mod candidate;
pub mod facts;
pub mod log;
pub mod rules;

/// The look of a flagged action: it involves someone else, or it is high stakes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlagKind {
    SomeoneElse,
    HighStakes,
}

/// What aq found for one tool call: its actions, the facts about each (in
/// the same order), the combined decision, and the PR conflicts for the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub actions: Vec<Action>,
    pub decision: Decision,
    pub facts: Vec<Facts>,
    pub conflicts: Vec<String>,
    /// The user the facts were judged against; `None` when `gh` could not
    /// say who they are.
    pub me: Option<Me>,
}

/// What a held card says about a flagged call: the band's look and label,
/// what it acts on, and the lines that explain it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flag {
    pub kind: FlagKind,
    pub label: String,
    pub target: String,
    /// A PR's title and the size of its change, or empty.
    pub about: String,
    /// What the call does and what to know before allowing it, in plain
    /// words, from Haiku.
    pub summary: String,
    /// What the facts say would be lost or is wrong, such as commits on no
    /// remote, from git and GitHub.
    pub warning: String,
    /// Haiku's lines are not in yet.
    pub pending: bool,
}

/// What aq knows about a question or option-menu card that may lead to a
/// flagged action.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FlagState {
    #[default]
    None,
    /// Haiku, then the facts, are checking it.
    Checking,
    Flagged(Flag),
}

/// Words that point at an action worth flagging. Matched whole and in any case.
const ACTION_WORDS: [&str; 11] = [
    "pr",
    "pull request",
    "issue",
    "merge",
    "push",
    "release",
    "tag",
    "force",
    "delete branch",
    "comment",
    "review",
];

/// Whether `text` mentions an action worth flagging: one of the action
/// words in any of its forms, a `#<number>` or a GitHub link. Cheap, so it
/// runs on every card.
pub fn mentions_action(text: &str) -> bool {
    let text = text.to_lowercase();
    let word_char = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let whole = |words: &str| {
        text.match_indices(words).any(|(i, _)| {
            !word_char(text[..i].chars().next_back())
                && !word_char(text[i + words.len()..].chars().next())
        })
    };
    let number = text.match_indices('#').any(|(i, _)| {
        let rest = &text[i + 1..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        digits > 0
            && !word_char(text[..i].chars().next_back())
            && !word_char(rest[digits..].chars().next())
    });
    number
        || text.contains("github.com/")
        || ACTION_WORDS
            .iter()
            .flat_map(|w| forms(w))
            .any(|w| whole(&w))
}

/// `word` and its s, es, ed and ing forms: "merging", "pushed", "tagged".
/// A word of two letters takes only an s ("PRs").
fn forms(word: &str) -> Vec<String> {
    if word.len() <= 2 {
        return vec![word.to_string(), format!("{word}s")];
    }
    let mut out: Vec<String> = ["", "s", "es", "ed", "ing"]
        .iter()
        .map(|end| format!("{word}{end}"))
        .collect();
    match word.strip_suffix('e') {
        Some(stem) => out.extend([format!("{word}d"), format!("{stem}ing")]),
        // A doubled last letter: "tagged", "tagging".
        None => {
            let last = word.chars().last().unwrap_or_default();
            out.extend([format!("{word}{last}ed"), format!("{word}{last}ing")]);
        }
    }
    out
}

/// What a flag is about, from the first facts that name it: a PR or issue
/// with its author, marked when someone is outside the user's org, or a
/// pushed branch. `None` when no facts name it.
pub fn target(facts: &[Facts], me: Option<&Me>) -> Option<String> {
    let suffix = |inside: &dyn Fn(&Me) -> bool| {
        if me.is_some_and(|me| !inside(me)) {
            " (outside your org)"
        } else {
            ""
        }
    };
    // Branches a call deletes, named together: "3 local branches in
    // fairway and wiistream".
    let branches: Vec<&facts::BranchFacts> = facts
        .iter()
        .filter_map(|f| match f {
            Facts::Branch(b) => Some(b),
            _ => None,
        })
        .collect();
    if let [b] = branches.as_slice() {
        return Some(format!("local branch {} in {}", b.branch, b.repo));
    }
    if !branches.is_empty() {
        let mut repos: Vec<&str> = branches.iter().map(|b| b.repo.as_str()).collect();
        repos.dedup();
        let repos = match repos.split_last() {
            Some((last, [])) => last.to_string(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        };
        return Some(format!("{} local branches in {repos}", branches.len()));
    }
    facts.iter().find_map(|f| match f {
        Facts::Branch(_) => None,
        Facts::Pr(p) => Some(format!(
            "{} PR #{} by {}{}",
            p.repo,
            p.number,
            p.author,
            suffix(&|me| p.inside(me))
        )),
        Facts::Issue(i) => Some(format!(
            "{} issue #{} by {}{}",
            i.repo,
            i.number,
            i.author,
            suffix(&|me| i.inside(me))
        )),
        Facts::Push(p) => Some(format!("{}/{} branch {}", p.owner, p.repo, p.branch)),
        Facts::Unknown => None,
    })
}

/// The title and size of the first PR the facts name, or empty.
pub fn about(facts: &[Facts]) -> String {
    facts
        .iter()
        .find_map(|f| match f {
            Facts::Pr(p) => Some(p.about()),
            _ => None,
        })
        .unwrap_or_default()
}

/// The config's `inside` and `outside` lists, set once when aq starts.
static SETTINGS: Mutex<(Vec<String>, Vec<String>)> = Mutex::new((Vec::new(), Vec::new()));

/// Sets the owners and repos to count as the user's own (`inside`) or
/// never (`outside`), besides what GitHub says.
pub fn set_ours(inside: Vec<String>, outside: Vec<String>) {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = (inside, outside);
}

/// The user, from `cache` or else from `gh`, with the `set_ours` lists. Only a success is kept, so a
/// failure is tried again on the next call.
pub fn me(cache: &Mutex<Option<Me>>, r: &dyn Runner, cwd: &Path) -> anyhow::Result<Me> {
    let mut cached = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(me) = &*cached {
        return Ok(me.clone());
    }
    let set = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let me = facts::load_me(r, cwd)?.with_settings(&set.0, &set.1);
    *cached = Some(me.clone());
    Ok(me)
}

/// Gathers the facts for each action and applies the rules. Without the
/// user's login, no facts can be trusted, so every action's are unknown.
pub fn check(
    actions: Vec<Action>,
    cwd: &Path,
    cache: &Mutex<Option<Me>>,
    r: &dyn Runner,
) -> Verdict {
    let (me, found, known) = match me(cache, r, cwd) {
        Ok(me) => {
            let found = actions
                .iter()
                .map(|a| facts::gather(a, cwd, &me, r))
                .collect();
            (me.clone(), found, Some(me))
        }
        Err(_) => {
            let nobody = Me {
                login: String::new(),
                orgs: Vec::new(),
                repos: Vec::new(),
                outside: Vec::new(),
            };
            (nobody, vec![Facts::Unknown; actions.len()], None)
        }
    };
    let decision = rules::decide_all(
        actions
            .iter()
            .zip(&found)
            .map(|(a, f)| rules::decide(a, f, &me)),
    );
    let mut conflicts = Vec::new();
    for line in found.iter().flat_map(|f| rules::conflicts(f, &me)) {
        if !conflicts.contains(&line) {
            conflicts.push(line);
        }
    }
    Verdict {
        actions,
        decision,
        facts: found,
        conflicts,
        me: known,
    }
}

/// Prompts that approve what the session proposed, matched whole, in any
/// case and without the full stop: `a`'s own message and what people type.
const APPROVALS: [&str; 13] = [
    "approved, carry on",
    "approved",
    "merge",
    "commit, push and open a pr",
    "go ahead with your recommendations",
    "go ahead",
    "carry on",
    "yes",
    "yes please",
    "do it",
    "merge it",
    "ship it",
    "lgtm",
];

/// Whether the prompt `text` approves what the session proposed.
pub fn approves(text: &str) -> bool {
    let text = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    APPROVALS.contains(&text.as_str())
}

/// Whether a prompt that approved the session's work lets `v` through.
/// Each action must be cleared, a push or merge to the default branch of
/// a repo of the user's, or something posted as the user in one. An action
/// aq could not place, or one posted as the user where aq could not tell
/// the repo, counts only when the session works in a repo of the user's
/// (`own_checkout`). A force push, a delete, a tag, a release, repo
/// settings or someone else's work still holds it.
pub fn approval_clears(v: &Verdict, own_checkout: bool) -> bool {
    let Some(me) = &v.me else {
        return false;
    };
    v.actions.iter().zip(&v.facts).all(|(a, f)| {
        let unplaced = matches!(f, Facts::Unknown);
        match rules::decide(a, f, me) {
            Decision::Cleared => true,
            Decision::Grey => own_checkout,
            d if d == rules::MAIN_BRANCH => true,
            d if d == rules::AS_YOU => !unplaced || own_checkout,
            _ => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Knows the user when `knows_me`; every other command fails. Counts
    /// the calls for the user's login.
    struct Gh {
        knows_me: bool,
        asked: AtomicUsize,
    }

    impl Runner for Gh {
        fn run(&self, _cwd: &Path, program: &str, args: &[&str]) -> anyhow::Result<String> {
            match (program, args) {
                ("gh", ["api", "user", ..]) => {
                    self.asked.fetch_add(1, Ordering::SeqCst);
                    if self.knows_me {
                        Ok("smnai\n".into())
                    } else {
                        anyhow::bail!("not logged in")
                    }
                }
                ("gh", ["api", "user/orgs", ..]) => Ok("nodo-labs-uk\n".into()),
                _ => anyhow::bail!("offline"),
            }
        }

        fn run_with(
            &self,
            cwd: &Path,
            program: &str,
            args: &[&str],
            _opts: facts::RunOpts,
        ) -> anyhow::Result<String> {
            self.run(cwd, program, args)
        }
    }

    fn actions(command: &str) -> Vec<Action> {
        candidate::candidates("Bash", &serde_json::json!({ "command": command }))
    }

    #[test]
    fn action_words_are_matched_whole_and_in_any_case() {
        for text in [
            "How should I merge PR #5?",
            "Shall I open a Pull Request?",
            "Reply on the issue?",
            "Push it?",
            "Tag v1.2 now?",
            "Force it?",
            "Delete branch fix-5?",
            "Post the comment?",
            "Fix #12 first?",
            "See https://github.com/nodo-labs-uk/socratui/pull/5 ok?",
            "Ready for review?",
            "Cut the release?",
        ] {
            assert!(mentions_action(text), "{text}");
        }
        for text in [
            "Which approach do you prefer?",
            "Should I prune the cache?",
            "Is colour #fff right?",
            "Step 2#5?",
            "Is the predicate right?",
            "Pressing on?",
        ] {
            assert!(!mentions_action(text), "{text}");
        }
    }

    #[test]
    fn action_words_match_their_s_es_ed_and_ing_forms() {
        for text in [
            "Merging now?",
            "Both PRs?",
            "Close the issues?",
            "Open two pull requests?",
            "Pushed it, carry on?",
            "Merged already, pushing on?",
            "Tagged it?",
            "Tagging v1.2?",
            "Force pushes?",
            "Commented there?",
            "Reviewed it?",
            "Releasing today?",
        ] {
            assert!(mentions_action(text), "{text}");
        }
    }

    #[test]
    fn a_failed_login_is_not_kept_and_leaves_every_fact_unknown() {
        let gh = Gh {
            knows_me: false,
            asked: AtomicUsize::new(0),
        };
        let cache = Mutex::new(None);
        let line = "git push --force origin fix && gh pr merge 5";
        for _ in 0..2 {
            let v = check(actions(line), Path::new("/w"), &cache, &gh);
            assert_eq!(v.actions.len(), 2);
            assert_eq!(v.facts, [Facts::Unknown, Facts::Unknown]);
            assert!(v.conflicts.is_empty());
            assert_eq!(
                v.decision,
                Decision::Flagged {
                    kind: FlagKind::HighStakes,
                    label: "FORCE PUSH"
                }
            );
        }
        assert_eq!(gh.asked.load(Ordering::SeqCst), 2, "tried again");
        assert!(cache.lock().unwrap().is_none());
    }

    #[test]
    fn the_user_is_looked_up_once() {
        let gh = Gh {
            knows_me: true,
            asked: AtomicUsize::new(0),
        };
        let cache = Mutex::new(None);
        for _ in 0..2 {
            let v = check(actions("git push origin fix"), Path::new("/w"), &cache, &gh);
            // The push's own lookups fail: grey, for Haiku.
            assert_eq!(
                (v.facts.as_slice(), v.decision),
                (&[Facts::Unknown][..], Decision::Grey)
            );
        }
        assert_eq!(gh.asked.load(Ordering::SeqCst), 1);
        assert_eq!(cache.lock().unwrap().as_ref().unwrap().login, "smnai");
    }

    #[test]
    fn only_whole_short_approvals_approve() {
        for text in ["Approved, carry on.", "go ahead", "Merge it!", " LGTM "] {
            assert!(approves(text), "{text}");
        }
        for text in ["yes, but don't merge", "Approved?", "what next?", ""] {
            assert!(!approves(text), "{text}");
        }
    }

    #[test]
    fn an_approval_clears_main_branch_and_as_you_in_your_repos_only() {
        let me = Me {
            login: "smnai".into(),
            orgs: vec!["nodo-labs-uk".into()],
            repos: vec!["wiistream/fairway".into()],
            outside: Vec::new(),
        };
        let push = |owner: &str, repo: &str, branch: &str| {
            Facts::Push(facts::PushFacts {
                owner: owner.into(),
                repo: repo.into(),
                branch: branch.into(),
                default_branch: "main".into(),
                pushes_tag: false,
            })
        };
        let verdict = |command: &str, facts: Vec<Facts>| {
            let actions = actions(command);
            let decision = rules::decide_all(
                actions
                    .iter()
                    .zip(&facts)
                    .map(|(a, f)| rules::decide(a, f, &me)),
            );
            Verdict {
                actions,
                decision,
                facts,
                conflicts: Vec::new(),
                me: Some(me.clone()),
            }
        };
        let main = verdict(
            "git push origin main",
            vec![push("nodo-labs-uk", "aq", "main")],
        );
        assert!(approval_clears(&main, false));
        let two = verdict(
            "git push origin fix && git push origin main",
            vec![
                push("nodo-labs-uk", "aq", "fix"),
                push("wiistream", "fairway", "main"),
            ],
        );
        assert!(
            approval_clears(&two, false),
            "a repo you can push to is yours"
        );
        let delete = verdict(
            "git push origin main && git branch -D fix",
            vec![push("nodo-labs-uk", "aq", "main"), Facts::Unknown],
        );
        assert!(!approval_clears(&delete, true), "{:?}", delete.decision);
        let theirs = verdict(
            "git push origin main",
            vec![push("wiistream", "other", "main")],
        );
        assert!(!approval_clears(&theirs, true));
        // A comment on an issue aq could not look up, and a call it could
        // not place, count only in a checkout of your own.
        let comment = verdict("gh issue comment 5 --body hi", vec![Facts::Unknown]);
        assert!(!approval_clears(&comment, false));
        assert!(approval_clears(&comment, true));
        let unplaced = verdict("gh pr merge \"$n\"", vec![Facts::Unknown]);
        assert_eq!(unplaced.decision, Decision::Grey);
        assert!(!approval_clears(&unplaced, false));
        assert!(approval_clears(&unplaced, true));
        let unknown = Verdict { me: None, ..main };
        assert!(!approval_clears(&unknown, true));
    }
}
