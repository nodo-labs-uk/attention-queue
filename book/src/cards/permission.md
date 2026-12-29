# Permission card

When Claude asks for permission to run a tool, the `PermissionRequest` hook sends the request to aq, and it becomes a permission card. Permission cards come first in the queue, because the session is stuck until you answer.

## What the card shows

The card shows Haiku's summary, then the tool's name. The request itself is hidden until `v` shows it under the tool's name. With the request shown, a shell command's time limit and own description follow the tool's name, so the request below is only the command. A chain of commands shows one step a line, after its `&&`, `||` or `;`, and your home folder shows as `~`. A quoted text of several lines, such as a commit message, shows only its first line and `…`. What runs is the command as written. A plan that Claude asks you to approve shows as its text. Other fields show as `key: value` lines. Long lines wrap at spaces.

## The summary

Above the request, a line starting `Summary:` says what the call does, in one sentence of about 20 words. It leads with anything lasting, such as what is deleted, changed outside the repository or sent to another machine, and leaves out set-up and checks. aq asks Claude Haiku for it when the card arrives, through your own `claude` login, with the last two turns of the session, so Haiku knows what the agent is working on. For a merge it says what the pull request changes. It takes a second or two; until then the line reads `Summarising…`. Without Claude Code, [Codex's fast model writes it](../agents.md#summaries-without-claude).

On a plan, Haiku lists the plan's key points instead, one per line under `Key points:`, in up to eight rows. Anything risky, or a question the plan leaves for you, comes first.

## Approving a plan

![A plan comes up as a card with Haiku's key points; y approves it and picks yes in Claude Code's own plan menu](../media/plan.svg)

Claude Code shows its own "Would you like to proceed?" menu for a plan as well as asking aq. aq keeps that menu off the queue while the plan's card waits. `y` approves the plan and picks "Yes, and use auto mode" in the menu for you. `n` sends your reason, and Claude stays in plan mode and changes the plan. To pick another option, such as approving edits by hand, answer the menu in the session's window.

The summary is a model's reading of the request and it can be wrong. The request is what Claude will run: `v` shows it.

`y` allows on the summary alone. Until the summary arrives, `y` waits for it. If there is no summary to go on, because it failed or the screen is too short to show it, the card shows the request and `y` needs you to have scrolled to its end. The same holds if you open the request with `v` before the summary arrives. A [flagged action](flagged.md) hides its request in the same way, under the summary in its band.

## Keys

| Key | What it does |
|---|---|
| `y` | allow, on Haiku's summary. On a plan, `y` also answers Claude's own plan menu with "Yes, and use auto mode" |
| `n` | deny, with a reason Claude reads |
| `v` | show the whole request, or hide it again |
| `j` `k` | scroll the request |
| `PgUp` `PgDn` | scroll a page |
| `G` | go to the end |
| `g` | go to the session's window |
| `c` | copy the command of the request and every web link in it; with more than one, a list opens to untick the ones you don't want |

## If you answer in the window

You can still answer the prompt in the session's own window. The card then stays, marked "answered elsewhere", until you press a key.

If aq is not running, or quits while a request waits, the normal permission prompt shows in the session's window.
