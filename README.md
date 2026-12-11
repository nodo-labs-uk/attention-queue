<h1 align="center"><img src="docs/media/banner.svg" width="640" alt="aq: attention queue for coding agents. Only what needs you, one key per decision."></h1>

<p align="center"><b>One queue for everything your coding agents need from you.</b><br>
aq watches your Claude Code, Codex and Antigravity sessions in tmux. Only the permission prompts, questions and decisions reach you, one card at a time, and each takes one key.</p>

<p align="center"><img src="docs/media/philosophy.gif" width="800" alt="Your brain is serial, your agents are not. Without aq, five agent sessions throw diffs, questions and permission prompts at you all at once and they pile up. With aq, they wait in one queue, routine work carries on, and each card reaches you on its own. It opens to show what it says, such as Claude Haiku's one-line summary of a permission prompt, and one key answers it."></p>

<p align="center">
  <a href="https://github.com/nodo-labs-uk/attention-queue/releases/latest"><img src="https://img.shields.io/github/v/release/nodo-labs-uk/attention-queue?label=release&color=7aa2f7" alt="Latest release"></a>
  <a href="https://github.com/nodo-labs-uk/attention-queue/actions/workflows/release.yml"><img src="https://img.shields.io/github/actions/workflow/status/nodo-labs-uk/attention-queue/release.yml?label=build" alt="Build status"></a>
  <a href="https://nodo-labs-uk.github.io/attention-queue/"><img src="https://img.shields.io/badge/docs-book-9ece6a" alt="Documentation"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%C2%B7%20tmux-bb9af7" alt="Linux and tmux">
  <img src="https://img.shields.io/badge/made%20with-Rust-e0af68" alt="Made with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/nodo-labs-uk/attention-queue?color=565f89" alt="MIT licence"></a>
</p>

<p align="center">
  <a href="#why-aq">Why aq</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#key-features">Key features</a> ·
  <a href="#see-it-work">See it work</a> ·
  <a href="#first-keys">First keys</a> ·
  <a href="#compared-with-other-tools">Compared</a> ·
  <a href="https://nodo-labs-uk.github.io/attention-queue/">Documentation</a>
</p>

## Why aq

- **aq decides what reaches you.** Routine work carries on without you. Permission prompts, questions, plans and finished turns from every session wait in one queue and come to you one card at a time. A card that arrives while you are on another waits its turn, so nothing takes the screen from under you.
- **One key moves a session on.** `y` allows a command, `a` approves a turn, `1`-`9` sends a saved reply, and `s` sends your review comments back. You answer from aq, without hunting through tmux windows.
- **Permission prompts you can read at a glance.** Claude Haiku sums up each request in one line: what the call does and why. `v` shows the whole request when you want it.
- **Need more control? Pick a mode per project.** A project starts in vibe mode: the agent codes, and only its questions and permission prompts reach you. `M` moves it to review mode, where you read each finished turn's diff, comment on its lines as in a PR, and send the comments back with one key. Step mode makes each edit wait for your yes.
- **Want to really understand the code? Quiz mode asks you about it.** When a session finishes a turn, aq picks parts of its diff and asks you to explain them in your own words. An answer that is not right gets a leading question and another try, so you know the change before you build on it.

aq works with Claude Code, Codex and Antigravity, which all join through hooks, and with any model that they run. Around the queue are smaller tools: `T` sums up a turn, `W` says where a session is up to, and `F` hands the work to another agent.

[![Play the one-minute demo: three sessions at work, where a permission prompt is allowed, a finished turn is reviewed and the comment sent back, a question is answered, W says where a session is up to, and F hands a session to Codex in its own worktree, all from aq](docs/media/hero-poster.svg)](docs/media/hero.svg)

## Get started

**You need** Linux, tmux and at least one of Claude Code, Codex or Antigravity ([what works with each](https://nodo-labs-uk.github.io/attention-queue/agents.html)). The GitHub features also need `gh`, logged in as you.

> [!TIP]
> **Quickest install: paste this into Claude Code, Codex or Antigravity and let it do the setup.**
>
> ```text
> Set up aq (https://github.com/nodo-labs-uk/attention-queue) for me.
>
> 1. Install it: download aq-x86_64-linux.tar.gz from the latest release
>    (https://github.com/nodo-labs-uk/attention-queue/releases/latest), or
>    clone the repo and run `cargo install --path .`.
>    Make sure `aq` is on my PATH and `aq --help` runs.
> 2. Run `aq setup` and show me what it would add to the settings of each
>    agent I have (Claude Code, Codex, Antigravity). Once I say yes, run
>    `aq setup --yes`. It keeps each old file as <file>.before-aq.
> 3. Check that tmux is installed, and tell me which running agent sessions
>    need a restart to pick up the hooks.
>
> Don't change anything else.
> ```

Then run `aq` in a tmux window. The tour starts on its own.

<details>
<summary>Install by hand</summary>

1. Take the binary from the [latest release](https://github.com/nodo-labs-uk/attention-queue/releases/latest):

   ```sh
   curl -fsSL https://github.com/nodo-labs-uk/attention-queue/releases/latest/download/aq-x86_64-linux.tar.gz | tar xz
   install aq-x86_64-linux/aq ~/.local/bin/
   ```

   or build it from source with `cargo install --path .`.

2. Run `aq setup`. It shows the hooks it would add for each agent you have (Claude Code, Codex, Antigravity), asks before it writes, and keeps your old file beside the new one as `<file>.before-aq`. Then it offers, as a separate question, to let Claude Code run `git push` and `gh pr merge` without its own prompt, so only aq's check of risky actions asks. The tour's second page offers the same with `a`.

   To do it by hand for Claude Code instead, add the hooks from [`contrib/settings-hooks.json`](contrib/settings-hooks.json) to `~/.claude/settings.json`. Merge them into your existing `PreToolUse`, `PostToolUse` and `PermissionRequest` arrays. If you replace the arrays, your other hooks stop running. [Hooks](https://nodo-labs-uk.github.io/attention-queue/hooks.html) explains each one, and [Codex and Antigravity](https://nodo-labs-uk.github.io/attention-queue/agents.html) has their hooks.
3. Restart agent sessions that were running before you added the hooks.
4. Run `aq` in a tmux window.

</details>

## Key features

### Decide with one key

| Feature | What you get |
|---|---|
| [**One queue**](https://nodo-labs-uk.github.io/attention-queue/queue.html) | Diffs, edits, permission prompts and questions from all your sessions arrive as cards, one at a time. |
| [**Permission prompts**](https://nodo-labs-uk.github.io/attention-queue/cards/permission.html) | A line from Claude Haiku says what the call does and why, or a plan's key points, and that is all the card shows: `v` brings up the whole request. `y` allows it, and approves a plan in Claude's own menu too. |
| [**Flagged actions**](https://nodo-labs-uk.github.io/attention-queue/cards/flagged.html) | Merges, pushes to main, force pushes and comments posted as you wait for a yes, in every mode. A push to main, a merge or a comment that you have just approved is not asked about again, in your own repos. |
| [**Questions and your move**](https://nodo-labs-uk.github.io/attention-queue/cards/question.html) | Every finished turn becomes a card, so you never go hunting through tabs. `a` approves, `d` stops for now, `Enter` replies, `T` sums up the turn, `c` copies a link or a command from it, `Space` leaves it for later. A reply that leaves you several decisions, questions or things to do shows them one at a time, and your answers go back as one message. |

### Check what your agents change

| Feature | What you get |
|---|---|
| [**Review like a PR**](https://nodo-labs-uk.github.io/attention-queue/cards/review.html) | Comment on lines of a finished turn's diff and send them back as one message. |
| [**A mode per project**](https://nodo-labs-uk.github.io/attention-queue/modes.html) | Check nothing (the default), review each turn, approve each edit, or get quizzed on the change. |
| [**GitHub PR review**](https://nodo-labs-uk.github.io/attention-queue/cards/pr-review.html) | `R` opens any open PR as a review card. Comments go to the session to fix, or to GitHub as one review. Approve with no comments and aq asks whether to merge it. |

### Ask without getting in the way

| Feature | What you get |
|---|---|
| [**Quick questions**](https://nodo-labs-uk.github.io/attention-queue/tools.html) | `W` says where a session is up to, and `T` sums up its latest turn. Haiku answers from the session's last two turns in a few seconds, and nothing is added to the session's conversation or its context. `b` asks anything with Claude Code's own `/btw`, and only the answer shows. |
| **Throwaway answers** | Each answer opens in a window over what you were doing and goes when you close it. Card summaries read the session's last turns too. |
| [**Hand work to another agent**](https://nodo-labs-uk.github.io/attention-queue/sessions.html) | `F` opens the session's work in Claude Code, Codex or Antigravity, in a new window and, in a repo, a git worktree of its own; the first session keeps running and you stay in aq. Claude Code to Claude Code, or Codex to Codex, forks the whole conversation; any other pair starts with the latest turns and the path to the transcript. |
| [**Quick sessions**](https://nodo-labs-uk.github.io/attention-queue/tools.html#quick-session) | `E` opens a throwaway session of your agent in a popup for a small job, such as an email, in a folder of its own away from your projects. |

### Run many sessions

| Feature | What you get |
|---|---|
| [**Any agent**](https://nodo-labs-uk.github.io/attention-queue/agents.html) | Claude Code, Codex and Antigravity sessions join the same queue through hooks of their own. Without Claude Code, aq writes its summaries with Codex's models. |
| [**Sessions view**](https://nodo-labs-uk.github.io/attention-queue/sessions.html) | With nothing waiting, watch every session live in tabs, or in zen mode (`z`) with no tabs. Message one, switch its model, open its `/mcp`, hand it over to another agent with `F`, or stop it. |
| [**New sessions**](https://nodo-labs-uk.github.io/attention-queue/new-sessions.html) | `N` starts a session of Claude Code, Codex or Antigravity (`Ctrl-T` picks), in a worktree of its own if you like. `O` opens one for each repo in a folder. |
| [**Messages**](https://nodo-labs-uk.github.io/attention-queue/cards/message.html) | A session runs `aq tell` to ask another for work, and you approve the message first. |
| **Restarts** | Unsent comments survive aq restarting, and after a reboot aq reopens the sessions that were open. |
| **Typed text kept** | Close a box by mistake and `Ctrl-P` in the next one brings its text back. aq keeps the last 10, sent or not; `F4` changes the number. |

aq is keyboard first, with vim keys and a short tour on the first run. It connects to each agent through hooks; if aq isn't running, the hooks do nothing and the agent carries on as normal.

[What works for each agent, and how to set it up](https://nodo-labs-uk.github.io/attention-queue/agents.html) · [Why it works this way](https://nodo-labs-uk.github.io/attention-queue/introduction.html#design-principles)

## See it work

<details>
<summary>Review a finished turn and send the comment back</summary>

![A finished turn becomes a review card, and the comment goes back to the session](docs/media/review.svg)
</details>

<details>
<summary>Allow or refuse each edit in step mode</summary>

![An edit waiting on a step card, allowed with y, then another rejected with a reason](docs/media/step.svg)
</details>

<details>
<summary>Explain the change in quiz mode</summary>

![A quiz question on part of the diff: a first try gets a leading question, the second is marked right](docs/media/quiz.svg)
</details>

<details>
<summary>Answer a question or Claude's own menu</summary>

![A session asks to approve a PR draft and a approves it; then Claude's option menu is answered from a card](docs/media/questions.svg)
</details>

<details>
<summary>Work through a reply's decisions one at a time</summary>

![A reply leaves three things to do: each becomes a card of its own, answered with j/k and Enter, in your own words, and y; the last answer sends all three as one message](docs/media/items.svg)
</details>

<details>
<summary>Approve a plan from its card</summary>

![A plan comes up as a card with Haiku's key points; y approves it and picks yes in Claude Code's own plan menu](docs/media/plan.svg)
</details>

<details>
<summary>Switch between sessions and message one</summary>

![Switching between sessions, messaging one, and asking where it's up to](docs/media/sessions.svg)
</details>

<details>
<summary>Zen mode: one session, no tabs</summary>

![z hides the tabs and shows the picked session in a centred column; h and l still switch sessions](docs/media/zen.svg)
</details>

<details>
<summary>Start a session in a worktree or a new folder</summary>

![N starts a session: Ctrl-T steps through Codex and Antigravity back to Claude Code, Tab gives it a worktree of its own, then Ctrl-O starts one in a folder that is made for it](docs/media/new.svg)
</details>

<details>
<summary>A TL;DR of a session, and where it is up to</summary>

![T sums up the latest turn and W says where the session is up to; both read the session's last turns, and the session's own conversation is unchanged](docs/media/fork.svg)
</details>

<details>
<summary>Hand a Claude Code session over to Codex</summary>

![F picks an agent; Codex takes over in a new window and worktree, and aq stays on screen](docs/media/handoff.svg)
</details>

<details>
<summary>Review your own PR and merge it</summary>

![R lists the open PRs and opens one as a review card; a approves it with no comments, and y merges it by rebase](docs/media/merge.svg)
</details>

<details>
<summary>Change settings with F4</summary>

![F4 opens the settings; h and l choose a value, which is saved as it is chosen](docs/media/settings.svg)
</details>

<details>
<summary>Run a command the agent can't, in a shell popup</summary>

![Claude asks for a command that needs sudo; ! opens a shell with it typed in](docs/media/shell.svg)

Each project has one shell. `Ctrl-Q` hides it and it keeps running, so `sudo` does not ask for your password on every use.
</details>

<details>
<summary>The first-run tour</summary>

![The first-run tour: practice cards for review, step and quiz, then made-up sessions, asking for each key](docs/media/tour.svg)
</details>

## First keys

**On a card**

| Key | What it does |
|---|---|
| `y` `n` | allow or refuse an edit or a permission prompt |
| `c` `s` `a` | on a review: comment on a line, send the comments, approve |
| `a` `d` `Enter` | on a question: approve, stop for now (closes the card, sends nothing), or reply |
| `c` | on a question, message or permission card: copy all its links and code (commands, one-time codes), then untick the ones you don't want in the list it opens |
| `Space` | skip this card for now |
| `M` | switch this project's mode: review, step, quiz, vibe |

**Anywhere**

| Key | What it does |
|---|---|
| `W` `T` `b` | where is the session up to, sum up its last turn, ask it anything with `/btw` |
| `N` `R` | start a new session, review a GitHub PR |
| `!` `E` | the project's shell in a popup, which stays alive between uses, or a quick throwaway session for a small job |
| `Ctrl-Q` | close any window or popup |
| `Ctrl-P` `Ctrl-N` | in a box: text typed in boxes before, older or newer |
| `F1` `F2` `F3` `F4` | every key, the tour again, the keys row along the bottom, settings |

Moving around works as in vim. [Every key](https://nodo-labs-uk.github.io/attention-queue/keys.html)

## Compared with other tools

| | aq | [Claude Squad](https://github.com/smtg-ai/claude-squad) | [Conductor](https://www.conductor.build) | [Vibe Kanban](https://github.com/BloopAI/vibe-kanban) | [tuicr](https://github.com/agavra/tuicr) |
|---|---|---|---|---|---|
| Runs in | terminal | terminal | macOS app | browser | terminal |
| Works with sessions already running in tmux | ✓ | starts its own | starts its own | starts its own | any repo |
| One queue of what needs you, across sessions | ✓ | list of sessions | list of workspaces | task board | – |
| Line comments go back to the agent | ✓ directly | – | diff view | ✓ | ✓ clipboard or skill |
| Approve each edit before it lands | ✓ | – | – | – | – |
| Quiz on the change | ✓ | – | – | – | – |
| Permission prompts in the same place | ✓ | – | – | – | – |
| Starts new sessions | ✓ in a tmux window | ✓ | ✓ | ✓ | – |
| Sets up a worktree per session | optional, `Tab` on `N` | ✓ | ✓ | ✓ | – |

aq leaves branches to you and your agents, and merges a PR only when you say yes: start an agent however you like and aq picks it up. If you'd rather have one app that manages every session's branch for you, one of the others is a better fit.

## Files, development and licence

aq keeps its settings in `~/.config/aq/config.toml` and its state in `~/.local/state/aq/`. [Files and configuration](https://nodo-labs-uk.github.io/attention-queue/configuration.html) lists each file, and how to add your own theme.

For timesheets, aq can keep a log of the cards you work on, PR reviews included, in `~/.local/state/aq/activity.jsonl`. It is off unless you turn it on with `F4` or set `activity_log = true` in the config. aq keeps each line for 7 days; `F4` changes that. See [Activity log](https://nodo-labs-uk.github.io/attention-queue/configuration.html#activity-log-localstateaqactivityjsonl).

`cargo test` runs everything, including end-to-end tests against a private tmux server. `demo/record.py` re-records the videos with fake sessions and a stand-in `claude`, so it needs no login and costs nothing. Pushing a `v*` tag builds a release.

[MIT](LICENSE): use it, change it and share it, for anything.

---

aq was built with [Claude Code](https://claude.com/claude-code). Issues, PRs and other contributions are welcome. You could also point your own agent at this repo and have it build you a version from scratch, but this one saves you the tokens.
