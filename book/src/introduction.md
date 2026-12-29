# aq

![aq: attention queue for coding agents. Only what needs you, one key per decision.](media/banner.svg)

aq is an opinionated terminal session manager and review panel for people who run several coding agents in tmux. It works with Claude Code, Codex, Antigravity and pi, which it has hooks for, and with any model that they run. aq manages your attention. Routine work carries on, and only the decisions that need you reach the queue. The queue shows one card at a time, and you answer each card with a single key:

- a diff to review when a session finishes its turn,
- an edit to allow before it is applied,
- a permission prompt,
- a question, or Claude's own menu of options,
- a risky GitHub action, such as a merge or a push to the default branch, held in every mode.

`R` opens a GitHub pull request as a review card too, so you can review a teammate's PR the same way.

A card that comes in while you are on another one waits its turn. It never takes the screen. When nothing is waiting, aq shows every session live, and you can message one, start a new one, or ask where it is up to.

`W` says where a session is up to and `T` sums up its latest turn, from the session's last turns, and the answer goes when you close it. Nothing is added to the session's own conversation. `F` hands a session's work to another agent, and `E` opens a throwaway Claude for a small job.

![Three sessions at work: a permission prompt is allowed, a finished turn is reviewed and the comment sent back, a question is answered, and W says where a session is up to, all from aq](media/hero.svg)

## How it works

aq connects to Claude Code through [hooks](hooks.md). When Claude wants to edit a file, asks for a permission or shows an option menu, the hook asks aq over a Unix socket and waits for your answer. When a session finishes its turn, aq reads its diff and its last message. If aq is not running, the hooks answer nothing and Claude carries on as normal.

aq does not start or own your sessions. Start Claude however you like, in any tmux window, and aq finds it.

Sessions of the Codex CLI, the Antigravity CLI and pi join the same queue through hooks of their own: see [Codex, Antigravity and pi](agents.md).

## Design principles

- **Your attention is the bottleneck.** The work comes to you in one queue, so you never cycle through windows to find the session that is waiting. Only decisions reach it, and each one takes a single key.
- **As involved as you want.** For each project, you choose to review every turn, approve every edit, get quizzed, or check nothing.
- **An easy review loop.** Comment on a line or a range of a diff, and send the comments to the session as one message, like a pull request review. The review is inspired by [tuicr](https://tuicr.dev/).
- **Checking to suit the project.** Each project has its own [mode](modes.md): review, step by step, quiz, peer or vibe.
- **Ask without interrupting.** Side questions go to a fork, so a session's context holds only its own work.
- **Any agent.** Claude Code, Codex, Antigravity and pi share the queue, and `F` moves work between them.
- **Unobtrusive.** aq runs beside your sessions. It needs tmux and the hooks, nothing else.
- **Keyboard first,** with vim keys.

## Requirements

- Linux or macOS.
- tmux, with aq and your Claude sessions running inside it.
- Claude Code, with the aq hooks added to its settings. [Codex, Antigravity or pi](agents.md) work in its place or beside it.
- For PR review and the checks on GitHub actions: `gh`, logged in as you.

aq is open source under the MIT licence: [github.com/nodo-labs-uk/attention-queue](https://github.com/nodo-labs-uk/attention-queue).
