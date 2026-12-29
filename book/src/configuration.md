# Files and configuration

You rarely need to edit these by hand: aq writes them as you use it.

`F4` opens the settings window. `j` and `k` pick a setting, and `h` and `l` choose its value, which aq saves at once. On a number, `Enter` lets you type one of your own. A change of agent applies the next time aq starts; the rest apply at once.

## Config: `~/.config/aq/config.toml`

![F4 opens the settings; h and l choose a value, which is saved as it is chosen](media/settings.svg)

| Setting | What it holds | Changed with |
|---|---|---|
| `theme` | the theme's name | `F4` |
| `modes` | each project's mode | `M` |
| `checks` | each project's [check](modes.md#a-check-before-the-review), the command peer mode runs before a review | `:check` |
| `default_mode` | `"vibe"`, `"review"`, `"step"`, `"quiz"` or `"peer"`: the mode of a project you have not set one for; vibe unless set | by hand |
| `hide_files` | whether review cards hide the file list | `f`, `F4` |
| `show_keys` | whether the keys row shows | `F3`, `F4` |
| `read_wpm` | the fast reader's speed | `↑` `↓` in the reader, `F4` |
| `tutorial_done` | whether the tour has been finished or skipped | the tour |
| `workspaces` | saved workspaces: a root folder and its repos | `O` |
| `agent` | `"claude"`, `"codex"` or `"pi"`: the agent that new sessions start and whose models write aq's [summaries](agents.md#summaries-without-claude) (with pi, summaries come from Claude Code or Codex). Unset, it is Claude Code if installed, else Codex, else pi | `F4` |
| `notifications` | whether a card that waits while you are away shows a [desktop notification](notifications.md); on unless set | `F4` |
| `activity_log` | whether aq writes the [activity log](#activity-log-localstateaqactivityjsonl) for timesheets. Off unless you set it | `F4` |
| `activity_log_days` | how many days the activity log keeps a line; 7 unless set | `F4` |
| `merge_method` | `"rebase"`, `"merge"` or `"squash"`: how aq merges a PR you approve with no comments; rebase unless set | `F4` |
| `peer_reviewer` | `"claude"` or `"codex"`: the agent that reviews in [peer mode](modes.md#peer-mode). Unset, or when it is of the session's own provider, aq uses an installed one of another provider | `F4` |
| `peer_rounds` | how many times the reviewer's comments or a failed check go back to the session before what is left comes to you; 2 unless set | `F4` |
| `typed_kept` | how many texts from closed boxes `Ctrl-P` can bring back; 10 unless set, 0 keeps none | `F4` |
| `replies` | the replies keys `1` to `9` send on a question card or a picked session, such as `replies = ["Merge it.", "Commit, push and open a PR."]`; three are set to start with | by hand |
| `inside` | owners (`"acme"`) or repos (`"acme/web"`) to count as yours for [flagged actions](cards/flagged.md), besides your orgs and the repos you can push to. Read when aq starts | by hand |
| `outside` | owners or repos never to count as yours, such as `outside = ["kevjp/medigan"]`, even where you can push. Read when aq starts | by hand |

`XDG_CONFIG_HOME` moves the folder.

## Themes

aq has five themes built in: tokyo-night, catppuccin-mocha, gruvbox-dark, rose-pine-dawn and ghostty. `F4` chooses one.

To add your own, put a `.toml` file in `~/.config/aq/themes/`. A theme with a built-in's name replaces it. Every colour is required:

```toml
name = "mine"
bg = "#1a1b26"      # background
panel = "#16161e"   # boxes and panels
line = "#232433"    # the cursor line
fg = "#c0caf5"      # text
dim = "#565f89"     # quiet text
acc = "#7aa2f7"     # accents and headings
hi = "#e0af68"      # highlights
add = "#9ece6a"     # added lines
add_bg = "#20303b"
del = "#f7768e"     # deleted lines
del_bg = "#37222c"
sel = "#283457"     # selection
key = "#7dcfff"     # key names in hints
ok = "#9ece6a"      # done and allowed
```

An optional `syntax` names one of the code highlighting themes bundled with aq; without it, aq builds one from the theme's own colours. A file with an error is skipped, with a warning.

## State: `~/.local/state/aq/state.json`

Review rounds, unsent comments and quiz progress, so a restart loses nothing. `XDG_STATE_HOME` moves the folder. If aq cannot read the file when it starts, it renames it to `state.json.bad` and starts empty, so nothing saved is written over.

## Flagged actions: `~/.local/state/aq/flags.jsonl`

One line for each GitHub action aq checked: what Claude ran, why it was flagged or cleared, and your answer. See [Flagged action](cards/flagged.md).

## Activity log: `~/.local/state/aq/activity.jsonl`

The activity log is for keeping track of your time in aq for a timesheet. It is off by default, and aq writes nothing to the file until you turn it on, with `F4` or in `config.toml`:

```toml
activity_log = true
```

Reading a diff, answering cards and reviewing someone else's PR in aq leave no trace in an agent's transcript, so a timesheet built from transcripts and commits cannot see that time. With the log on, aq writes one line when you press a key on a card, and at most one line a minute for the same card:

```json
{"checkout":"/home/you/.local/state/aq/pr/o-api-5","card":"review","repo":"o/api","pr":5,"main":"/home/you/devel/api","at":1764583200}
```

`at` is the time in Unix seconds and `card` is the card's kind. `repo`, `pr` and `main` (the clone the PR worktree belongs to) are there only on a PR review. aq logs only your key presses, so an aq window left open with nobody at it adds nothing. The tour's practice cards are not logged. The file stays on your machine; aq never sends it anywhere. Delete it whenever you like, and set `activity_log = false` to stop.

aq keeps a line for 7 days, or for the number of days in `activity_log_days`. While aq runs, it removes older lines when it starts and then once an hour, and deletes the file when no line is left.

## PR worktrees

`~/.local/state/aq/pr/` holds the worktrees aq makes to review PRs, one folder per PR, named `<owner>-<repo>-<number>`. `XDG_STATE_HOME` moves it. aq removes a worktree when you close the PR review or post the review, if it has no uncommitted changes and no session is working in it.

## Quick sessions

`~/.local/share/aq/quick/` is where `E`'s [quick sessions](tools.md#quick-session) run. `XDG_DATA_HOME` moves it. aq deletes the folder when a quick session closes, if the session left nothing in it.

## Socket

The hooks and `aq notify` reach aq over a Unix socket: `$XDG_RUNTIME_DIR/aq.sock`, or `/tmp/aq-$UID/aq.sock`. `AQ_SOCKET` overrides it. The socket's folder must be private to you; aq refuses to start if other users can open it.
