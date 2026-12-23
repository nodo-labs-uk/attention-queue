# Cards

Each kind of card has its own keys. These keys work on every card:

| Key | What it does |
|---|---|
| `Space` | skip this card for now |
| `B` | move it to the back of the queue |
| `b` | ask the session a [side question](../tools.md#side-questions) with `/btw` (not on a step card) |
| `W` | where are we: a short summary of what is done and what is left |
| `T` | Haiku sums up the latest turn, with what you most need to know or decide first |
| `!` | a [shell](../tools.md#shell) in a popup, in this project |
| `E` | a [quick session](../tools.md#quick-session): a throwaway Claude in a popup |
| `N` | a [new session](../new-sessions.md) in this project, of any agent |
| `O` | open a [workspace](../new-sessions.md#workspaces) |
| `M` | next [mode](../modes.md) for this project |
| `F1` `F2` `F3` | help, the tour, the keys row |
| `Q` | quit aq |

Moving around works as in vim, on every card that scrolls:

| Keys | Move |
|---|---|
| `j` `k` | a line |
| `Ctrl-d` `Ctrl-u` | half a page |
| `Ctrl-f` `Ctrl-b` | a whole page |
| `gg` `G` | first or last line |
| `{` `}` or `[c` `]c` | previous or next change |
| `H` `L` or `[[` `]]` | previous or next file; `Tab` also goes to the next one |

The kinds of card:

- [Review](review.md): a finished turn's diff.
- [PR review](pr-review.md): a pull request opened with `R`.
- [Step](step.md): one edit, waiting to be applied.
- [Shell change](shell-change.md): what a shell command changed, in step mode.
- [Permission](permission.md): Claude asks to run a tool.
- [Flagged action](flagged.md): a risky action Claude runs, held in every mode.
- [Question and option menu](question.md): a session asks you something.
- [Message between sessions](message.md): one session asks another to do something.
- [Login](login.md): a session is logged out.
- [Quiz](quiz.md): explain a piece of the diff.
