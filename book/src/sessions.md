# Sessions view

When nothing is waiting, aq shows a tab for each Claude session, with the picked session's screen live underneath.

![Switching between sessions, messaging one, and asking where it's up to](media/sessions.svg)

## Tabs

- `●` means the session is waiting for you; `○` means it is working. A session with only background jobs running counts as waiting, so messages still reach it.
- Each tab shows the session's permission mode when it is not auto (manual, plan, accept edits), and the project's mode when it is not review. The caption over the session's screen always shows its permission mode. Tabs share one width, so they line up in columns.
- Each [workspace](new-sessions.md#workspaces) gets a row of its own, and so does each other tmux session, led by its name.

While aq's window is showing, tmux's own status line is hidden, since the tabs list the sessions. It shows on your other windows, and comes back when aq quits.

## Zen mode

![z hides the tabs and shows the picked session in a centred column; h and l still switch sessions](media/zen.svg)

`z` hides the tabs and shows the picked session in the same centred column as the cards, under its caption. `h` and `l` still switch sessions, and `z` again brings the tabs back. aq remembers the setting when it restarts. If the session's screen has a table wider than the column, the column widens to fit it, up to the width of the window.

## Keys

| Key | What it does |
|---|---|
| `h` `l` (or `j` `k`) | pick a session |
| `Tab` | the session you last typed in, here or in its own window; `Tab` again goes back to the one before. Moving with `h` `l` does not count. |
| `g` | go to its window |
| `Enter` | message it: sent now, or once it is idle (`Esc` cancels) |
| `a` | approve: sends "Approved, carry on." now, or once it is idle |
| `1`-`9` | send that saved reply; the replies are in [`config.toml`](configuration.md), and the keys row (`F3`) shows them |
| `A` | message every session in its row, each once idle |
| `z` | zen mode: hide the tabs and show the session in the cards' column |
| `W` | ask where it is up to |
| `T` | Haiku sums up its latest turn |
| `b` | ask it a [side question](tools.md#side-questions) with `/btw`; only the answer shows |
| `r` | [read its last reply fast](tools.md#fast-reading) |
| `c` | copy every link and code in its last reply: web links, PR and issue numbers such as `#87` (as links into the session's GitHub repo), one-time codes such as `AB12-CD34`, commands in backticks (two words or more, starting with an installed program, and joined into one line if the reply broke them over two) and shell code blocks. A single word, a name, a file path or a sample ("like `ABCD-1234`") in backticks is left out. With more than one, a list opens to untick the ones you don't want; `!` in it types the row in the project's shell |
| `C` | the session's own window in a popup over aq, with `/mcp ` typed in; Enter shows the session's MCP servers, to connect, reconnect or turn one off. Ctrl-Q closes it, and the menu in the session with it |
| `p` | ask an idle session to open a PR (`/create-pr`) and go there |
| `m` | switch its model: `f` fable, `o` opus, `s` sonnet, `h` haiku |
| `F` | hand it over to another agent: `c` Claude Code, `x` Codex, `a` Antigravity, `p` pi |
| `P` | switch its permission mode: `a` auto, `m` manual, `e` accept edits, `p` plan |
| `x` | close the session's pane, after a yes (`claude --resume` reopens it) |
| `X` | restart it, to pick up changes: see [restarting and updating](#restarting-and-updating) |
| `Esc Esc` | stop what it is doing, as `Esc` in Claude Code; also drops a message queued for it |
| `s` | push the message queued for a busy session into its input box now; Claude Code reads it at its next step |
| `I` | stop what it is doing and send the queued message once it is back at its prompt |
| `M` | next mode for its project; the only way back from vibe mode |

## Messages

`Enter` opens a box to message the picked session. If the session is busy, the message waits and is sent once the session is idle at its prompt.

Claude Code's suggested next prompt, when it has one, shows in lighter text in the box. `Tab` or `Ctrl-F` fills it in.

`p` and `m` use Claude Code's own commands: `/create-pr`, and `/model`, which also makes the model the default for new sessions.

## Handing a session over

![F picks an agent; Codex takes over in a new window and worktree, and aq stays on screen](media/handoff.svg)

`F` opens the picked session's work in another agent, in a new window in the same tmux session. The old session keeps running, and you stay in aq: the status line names the new window. On a card, `F` hands over that card's session.

- In a git repo with at least one commit, Claude Code and Codex start in a git worktree of their own (`--worktree`), so the two sessions do not edit the same files. The worktree starts from a commit, so changes the old session has not committed stay in its folder; an agent that gets the latest turns is told where that folder is.
- Outside a repo, in a repo with no commit yet, or for Antigravity and pi, the new session starts in the same folder.

- The same agent forks the conversation: `claude --resume <id> --fork-session`, `codex fork <id>` or `pi --fork <id>`, with `--worktree` at the end when it gets one.
- Another agent starts with the session's latest turns, up to about 12,000 characters, and the path of its whole transcript.

The agent you pick must be on your `PATH`. With its hooks added (`aq setup`), the new session joins the queue like any other.

## Restarting and updating

`X` on the sessions view, or `:restart` anywhere, restarts a session to pick up what changed since it started: a new version of its agent, its settings, hooks, MCP servers or `CLAUDE.md`. On a card, it is the card's session. The agent stops and resumes the same conversation in the same pane, with `claude --resume <id>`, `codex resume <id>`, `agy --conversation <id>` or `pi --session <id>`, so the window and its tab stay where they are and its cards stay in the queue. A session started from a shell gets the shell back when it ends. aq restarts a session only at its prompt: a busy one restarts once its turn ends.

`:update` runs each installed agent's own updater, one after the other: `claude update`, `codex update`, `agy update` and `pi update self`. Then every session that started before its agent's program changed restarts, each at its prompt. If an updater fails, the status line gives its last line of output; run it in a shell (`!`) to see the rest, for example when npm needs `sudo`.

The top bar says when an update is due:

- "Codex 0.178.0 is out: :update" when npm has a newer release than the one installed. aq asks npm at most every 6 hours. Antigravity is not on npm, so aq cannot tell of its releases; it updates itself in the background, and then the next line applies.
- "2 sessions on an old version: :update" when an agent updated itself, as Claude Code and Antigravity do, and sessions still run the old program. aq looks every 10 minutes, without going online.

## Scrolling back

| Key | What it does |
|---|---|
| `Ctrl-U` `Ctrl-D`, `PgUp` `PgDn`, or the mouse wheel | scroll the session's screen back, into its conversation |
| `Home` | its oldest line |
| `G` or `End` | back to the latest |

Scrolling up past the screen reads the session's conversation from its transcript, so you can read further back than tmux keeps.
