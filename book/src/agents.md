# Codex, Antigravity and pi

aq started as a queue for Claude Code. It also takes sessions of the Codex CLI, the Antigravity CLI and pi: they show in the same tabs and make the same cards, and one aq can hold sessions of all four at once.

Claude Code lists its own sessions, so aq finds those without any setup. Codex, Antigravity and pi have no such list. Their sessions reach aq through hooks (for pi, an extension), so they need the setup below before aq can see them.

`aq setup` adds the hooks for every agent it finds installed. It shows what it would add and asks first, keeps hooks you already have, and leaves the old file beside the new one as `<file>.before-aq`. The sections below say what it writes, for adding them by hand.

## What works

| | Claude Code | Codex | Antigravity | pi |
|---|---|---|---|---|
| Sessions in the tabs, live view, go to window | yes | yes | yes | yes |
| Question and your move cards, replies | yes | yes | yes | yes |
| Review cards | yes | yes | yes | yes |
| Step mode | yes | yes, a file of a patch at a time | yes | yes |
| Flagged actions held | yes | yes | yes | yes |
| Permission cards | yes | yes | no: it has no hook for them | no: pi has no permission prompts |
| Its own menus as cards | yes | yes | no | no: it has none |
| `T`, `W` | from the transcript | from the transcript | from the transcript | from the session file |
| Card summaries | from the transcript | from the transcript | from the transcript | from the session file |
| Reopened after a reboot | yes | yes | yes (`agy --conversation`) | yes |
| `X` and `:restart` | yes | yes | yes | yes |
| [Login card](cards/login.md) and `:login` | `claude auth login` | `codex login` | `agy login` | `pi auth login` |
| `:update` | `claude update` | `codex update` | `agy update` | `pi update self` |
| A new release told of in the top bar | yes | yes | no: it is not on npm | yes |
| `F` to the same agent | a fork of the session | a fork of the session (`codex fork`) | a new session with its latest turns | a fork of the session (`pi --fork`) |
| `b` (`/btw`), `m`, `P`, `C` | yes | no: these are Claude Code's own commands | no | no |

Antigravity support is written from its hooks reference and from transcripts other people published. It has not been run against a real Antigravity session yet. If something is off, please open an issue with the hook input or the transcript line that aq misread.

## Codex

Merge [`contrib/codex-hooks.json`](https://github.com/nodo-labs-uk/attention-queue/blob/main/contrib/codex-hooks.json) into `~/.codex/hooks.json`, keeping any hooks you already have. Codex asks you to review new hooks the next time it starts: choose to trust them, or they do not run.

| Hook | Command | What aq does with it |
|---|---|---|
| `SessionStart`, `UserPromptSubmit`, `Stop`, `Interrupt`, `SessionEnd` | `aq hook start`, `prompt`, `stop`, `end` | Keeps the session's record: its pane, its transcript and whether it is in a turn. |
| `PreToolUse` on `apply_patch` | `aq hook pre-tool` | In step mode, holds the patch until you answer a [step card](cards/step.md) for each file in it. One refused file refuses the whole patch. |
| `PreToolUse` on `Bash` and GitHub tools | `aq hook pre-tool` | Holds [flagged actions](cards/flagged.md). |
| `PostToolUse` | `aq hook post-tool` | Notes the files each session touched, for review cards. |
| `PermissionRequest` | `aq hook permission` | Shows the request as a [permission card](cards/permission.md). |

Every command takes `--agent codex`.

Three things differ from Claude Code:

- Codex runs its `SessionStart` hook with the first prompt, not when it opens. Until then aq lists a Codex session it finds in a tmux pane at its prompt or at a menu, so you can send the first message or answer the menu from aq.
- With `approvals_reviewer = "auto_review"` in Codex's config, Codex's own reviewer answers permission requests, so few reach aq. Flagged actions are still held.
- If aq does not answer a permission request, Codex shows its own menu in the window. aq shows that menu as a card too.

## Antigravity

Merge [`contrib/antigravity-hooks.json`](https://github.com/nodo-labs-uk/attention-queue/blob/main/contrib/antigravity-hooks.json) into `~/.gemini/config/hooks.json`. Run `/hooks` in a session to check that they loaded. Every command takes `--agent antigravity`.

Antigravity makes every `PreToolUse` hook give a decision. When aq has nothing to say, its hook answers `allow`, which leaves the call to Antigravity's own permission rules. It never answers `auto_approve`.

A session shows in aq once one of its hooks has run. aq cannot read Antigravity's input box, so it sends a message only after a turn has ended.

## pi

pi has no hooks file. It loads extensions written in TypeScript, so `aq setup` writes aq's extension, [`contrib/pi-extension.ts`](https://github.com/nodo-labs-uk/attention-queue/blob/main/contrib/pi-extension.ts), to `~/.pi/agent/extensions/aq.ts`. To add it by hand, copy that file there. Run `/reload` in pi sessions that are already running. When a newer aq changes the extension, `aq setup` offers to replace it.

The extension runs `aq hook ... --agent pi` on these events of pi's:

| pi event | Command | What aq does with it |
|---|---|---|
| `session_start`, `before_agent_start`, `agent_settled`, `session_shutdown` on quit | `aq hook start`, `prompt`, `stop`, `end` | Keeps the session's record: its pane, its session file and whether it is in a turn. |
| `tool_call` on `edit` and `write` | `aq hook pre-tool` | In step mode, holds the edit until you answer its [step card](cards/step.md). |
| `tool_call` on `bash` | `aq hook pre-tool` | Holds [flagged actions](cards/flagged.md). |
| `tool_result` on `bash`, `edit` and `write` | `aq hook post-tool` | Notes the files each session touched, for review cards. |

pi runs no permission prompts, so there are no permission cards. A refused or held call is blocked, and pi's model gets the reason as the tool's result. With no aq running, the extension lets every call go on.

A session shows in aq once pi has started with the extension loaded. aq sends a message only after a turn has ended. pi has no `--worktree`, so a new or handed-over pi session starts in the same folder.

## Summaries without Claude

`T`, `W`, the summary on a permission card and the check of a flagged action are written by a model. aq runs it through the command line of the agent in the `agent` setting of [`config.toml`](configuration.md):

```toml
agent = "codex"   # or "claude"
```

Unset, aq uses Claude Code if `claude` is installed, and Codex if only `codex` is. The same setting picks the agent that `N`, `O` and `E` start. `agent = "pi"` starts pi sessions, and summaries still come from Claude Code or Codex, whichever is installed.

| | Claude Code | Codex |
|---|---|---|
| Short summaries, `T` and `W` | Haiku | the first model Codex lists as fast |
| Quiz questions | the session's model, read-only | Codex's default model, in a read-only sandbox |

Summaries, flag checks, `T` and `W` put the last two turns of the session's transcript before the question. aq does not fork the session for them: a fork loads the whole session, which takes seconds longer. Haiku runs at low effort with thinking off, which halves a flag check. If a session has no transcript, `T` and `W` fall back to a fork of a Claude Code session.
