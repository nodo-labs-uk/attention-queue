//! The activity log, for timesheets: with `activity_log` on in the config,
//! a JSON line for the card you press keys on, at most one a minute per
//! card. Reading a diff or reviewing someone's PR in aq leaves nothing in an
//! agent's transcript, so without this a timesheet cannot see that time.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::model::Card;
use crate::pr::app::PrReview;

/// The log file in `state_dir`.
pub fn log_path(state_dir: &Path) -> PathBuf {
    state_dir.join("activity.jsonl")
}

/// How many days the log keeps a line: `activity_log_days`, kept up to
/// date as the config is saved.
pub static KEEP_DAYS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(7);

/// Keys on the same card closer together than this write one line.
pub const EVERY: Duration = Duration::from_secs(60);

/// The line for a key on `card`, without its time, which the runtime adds
/// when it writes the line. `pr` is the PR the card reviews, if any.
pub fn entry(card: &Card, pr: Option<&PrReview>) -> Value {
    let mut v = json!({
        "checkout": card.checkout.0,
        "card": crate::ui::kind_label(&card.kind),
    });
    if let Some(pr) = pr {
        v["repo"] = json!(pr.info.repo);
        v["pr"] = json!(pr.info.number);
        v["main"] = json!(pr.main);
    }
    v
}

/// `entry` with `at`, the time now in Unix seconds.
pub fn stamped(mut entry: Value) -> Value {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    entry["at"] = json!(at);
    entry
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, ReviewCard};
    use crate::pr::PrInfo;

    #[test]
    fn a_pr_review_line_names_the_repo_and_pr() {
        let card = crate::queue::tests::card(
            1,
            "/s/aq/pr/o-api-5",
            CardKind::Review(ReviewCard::default()),
            0,
        );
        let pr = PrReview {
            info: PrInfo {
                repo: "o/api".into(),
                number: 5,
                title: String::new(),
                body: String::new(),
                author: "alice".into(),
                head_ref: "fix".into(),
                base_ref: "dev".into(),
                head_sha: "abc".into(),
                url: String::new(),
                mine: false,
            },
            main: "/m/api".into(),
            made: true,
            base_ref: "origin/dev".into(),
            gh_diff: Err("unread".into()),
        };
        assert_eq!(
            entry(&card, Some(&pr)),
            json!({
                "checkout": "/s/aq/pr/o-api-5",
                "card": "review",
                "repo": "o/api",
                "pr": 5,
                "main": "/m/api",
            })
        );
    }

    #[test]
    fn stamped_adds_the_time() {
        let v = stamped(json!({"card": "step"}));
        assert!(v["at"].as_u64().is_some_and(|at| at > 1_700_000_000));
        assert_eq!(v["card"], "step");
    }
}
