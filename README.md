<h1 align="center"><img src="docs/media/banner.svg" width="640" alt="aq: attention queue for coding agents. Only what needs you, one key per decision."></h1>

<p align="center"><b>Your agents run in parallel. Your attention doesn't.</b><br>aq queues what they need from you, and one key answers each.</p>

<p align="center"><img src="docs/media/philosophy.gif" width="800" alt="Without aq, five agent sessions send diffs, questions and permission prompts at you all at once, and the pressure builds. With aq, they wait in one queue, routine work carries on, and each card reaches you on its own, where one key answers it."></p>

<p align="center">
  <a href="https://github.com/nodo-labs-uk/attention-queue/releases/latest"><img src="https://img.shields.io/github/v/release/nodo-labs-uk/attention-queue?label=release&color=7aa2f7" alt="Latest release"></a>
  <a href="https://github.com/nodo-labs-uk/attention-queue/stargazers"><img src="https://img.shields.io/github/stars/nodo-labs-uk/attention-queue?style=flat&color=f0c674" alt="GitHub stars"></a>
  <a href="https://github.com/nodo-labs-uk/attention-queue/actions/workflows/release.yml"><img src="https://img.shields.io/github/actions/workflow/status/nodo-labs-uk/attention-queue/release.yml?label=build" alt="Build status"></a>
  <a href="https://nodo-labs-uk.github.io/attention-queue/"><img src="https://img.shields.io/badge/docs-book-9ece6a" alt="Documentation"></a>
  <img src="https://img.shields.io/badge/platform-Linux%20%C2%B7%20macOS%20%C2%B7%20tmux-bb9af7" alt="Linux, macOS and tmux">
  <img src="https://img.shields.io/badge/made%20with-Rust-e0af68" alt="Made with Rust">
  <a href="LICENSE"><img src="https://img.shields.io/github/license/nodo-labs-uk/attention-queue?color=565f89" alt="MIT licence"></a>
</p>

<p align="center">
  <a href="#why-aq">Why aq</a> ·
  <a href="#install">Install</a> ·
  <a href="#features">Features</a> ·
  <a href="https://nodo-labs-uk.github.io/attention-queue/">Documentation</a> ·
  <a href="https://aq.nodolabs.co.uk">Website</a>
</p>

## Why aq

- **Only what needs you.** Questions and permission prompts from every session wait in one queue. Routine work carries on.
- **One key per decision.** `y` allows, `a` approves, `1`-`9` sends a saved reply.
- **Permission prompts in one line.** Claude Haiku says what the call does and why.
- **Need more control?** Review mode shows each finished turn as a diff to comment on, like a PR. Step mode holds each edit for your yes.
- **Want to really understand the code?** Quiz mode asks you to explain the change in your own words.

Works with Claude Code, Codex, Antigravity and pi, on any model.

<p align="center"><img src="docs/media/hero.svg" width="860" alt="Three sessions at work in tmux: a permission prompt is allowed with y, a finished turn is reviewed and a comment sent back, a question is answered with a number key, W says where a session is up to, and F hands a session to Codex in its own worktree, all from aq"></p>

## Install

You need Linux or macOS, tmux and Claude Code, Codex, Antigravity or pi.

```sh
curl -fsSL https://raw.githubusercontent.com/nodo-labs-uk/attention-queue/main/install.sh | sh
```

The script downloads the latest build for your machine (Linux, or macOS on Apple silicon or Intel), checks it and puts `aq` in `~/.local/bin`. Then it runs `aq setup`, which shows the hooks it would add for each agent you have and asks before it writes. Then run `aq` in a tmux window; a short tour starts on its own. Restart agent sessions that were already running, so they pick up the hooks. When aq is not running, the hooks do nothing and your agents carry on as normal.

<details>
<summary>Or let your agent set it up</summary>

Paste this into Claude Code, Codex, Antigravity or pi:

```text
Set up aq (https://github.com/nodo-labs-uk/attention-queue) for me.

1. Install it: download the build for my machine (aq-x86_64-linux,
   aq-aarch64-macos or aq-x86_64-macos, as .tar.gz) from the latest release
   (https://github.com/nodo-labs-uk/attention-queue/releases/latest), or
   clone the repo and run `cargo install --path .`.
   Make sure `aq` is on my PATH and `aq --help` runs.
2. Run `aq setup` and show me what it would add to the settings of each
   agent I have (Claude Code, Codex, Antigravity, pi). Once I say yes, run
   `aq setup --yes`. It keeps each old file as <file>.before-aq.
3. Check that tmux is installed, and tell me which running agent sessions
   need a restart to pick up the hooks.

Don't change anything else.
```
</details>

[Install](https://nodo-labs-uk.github.io/attention-queue/install.html) has building from source and setting up the hooks by hand.

## Features

### Review a finished turn like a PR

Comment on lines of the diff, and `s` sends every comment back to the session as one message.

![A finished turn becomes a review card, and the comment goes back to the session](docs/media/review.svg)

### Decisions one at a time

A reply that leaves you several decisions, questions or things to do shows them one at a time. Your answers go back as one message.

![A reply leaves three things to do: each becomes a card of its own, answered with j/k and Enter, in your own words, and y; the last answer sends all three as one message](docs/media/items.svg)

### Plans and permissions in a line

Claude Haiku sums up each permission prompt, and the key points of a plan. `y` allows it, `v` shows the whole request.

![A plan comes up as a card with Haiku's key points; y approves it and picks yes in Claude Code's own plan menu](docs/media/plan.svg)

### Every session in one place

With nothing waiting, watch every session live. Message one, switch its model, ask where it is up to, or stop it. Restart a session to pick up new settings or a new version, and update every agent with `:update` when the top bar says a release is out. When a session is logged out, log in from its card, or press `F` to carry on in another agent.

![Switching between sessions, messaging one, and asking where it's up to](docs/media/sessions.svg)

### Hand work to another agent

`F` opens a session's work in Claude Code, Codex, Antigravity or pi, in a new window and its own git worktree. The first session keeps running.

![F picks an agent; Codex takes over in a new window and worktree, and aq stays on screen](docs/media/handoff.svg)

### Review and merge PRs

`R` opens any open pull request as a review card. Approve it with no comments and aq asks whether to merge it.

![R lists the open PRs and opens one as a review card; a approves it with no comments, and y merges it by rebase](docs/media/merge.svg)

Merges, pushes to main, force pushes and posted comments wait for your yes in every mode.

### Answer from a notification

When a card waits and you are elsewhere, a desktop notification shows its summary with buttons to answer it. If aq runs on a server, run `aq notify <host>` on your Linux desktop: it works over ssh, with no other service. `F4` turns notifications off.

## Documentation

The [aq book](https://nodo-labs-uk.github.io/attention-queue/) covers the rest:

- [Modes](https://nodo-labs-uk.github.io/attention-queue/modes.html): vibe, review, step, quiz and peer, where a second model reviews the first.
- [Cards](https://nodo-labs-uk.github.io/attention-queue/cards/index.html): each kind of card and its keys.
- [Every key](https://nodo-labs-uk.github.io/attention-queue/keys.html), also on `F1` in aq.
- [Codex, Antigravity and pi](https://nodo-labs-uk.github.io/attention-queue/agents.html): what works with each agent.
- [Desktop notifications](https://nodo-labs-uk.github.io/attention-queue/notifications.html), from this computer or a server.
- [Files and configuration](https://nodo-labs-uk.github.io/attention-queue/configuration.html), including the optional activity log for timesheets.
- [Compared with other tools](https://nodo-labs-uk.github.io/attention-queue/comparison.html): Claude Squad, Conductor, Vibe Kanban and tuicr.

## Development and licence

`cargo test` runs everything, including end-to-end tests against a private tmux server. `demo/record.py` re-records the videos with fake sessions, so it needs no login and costs nothing. Pushing a `v*` tag builds a release. `site/deploy.sh` publishes the website, with the videos, to Cloudflare Pages.

[MIT](LICENSE). aq was built with [Claude Code](https://claude.com/claude-code). Issues and PRs are welcome.
