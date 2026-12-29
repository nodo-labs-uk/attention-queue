# Every key

This is the same list as aq's help page (`F1`).

## Anywhere

| Key | What it does |
|---|---|
| `F1` | help |
| `F2` | the tour again |
| `F3` | show or hide the keys row |
| `F4` | settings: `j` `k` pick a setting, `h` `l` choose its value, which is saved at once; `Enter` types a number |
| `M` | next mode for this project |
| `Ctrl-Q` | close any window or popup; `Esc` closes aq's own windows too |
| `Q` | quit aq |
| `b` | ask the session a side question with `/btw`; only the answer shows (on a step card, `b` moves back a word) |
| `W` | where are we: a short summary of what is done and what is left |
| `T` | Haiku sums up the latest turn, with what you most need to know or decide first |
| `F` | hand the session over to another agent: `c` Claude Code, `x` Codex, `a` Antigravity, `p` pi |
| `!` | this project's shell in a popup; it stays alive when the popup closes |
| `E` | a quick, throwaway Claude session in a popup |
| `N` | a new session in this project; `Ctrl-T` in the box picks the agent |
| `O` | open a workspace |
| `:` | run a command by name: `check`, `help`, `login`, `model`, `new`, `open`, `quit`, `restart`, `settings`, `tour` or `update`, each doing what its key does. `:check` sets the command that [peer mode](modes.md#a-check-before-the-review) runs in this project. `:restart` and `:update` are described under [restarting and updating](sessions.md#restarting-and-updating). `:login` logs in to the session's agent, as on a [login card](cards/login.md). `:model` switches the model of the card's session, or with no card the picked one (Claude Code only). The first letter is enough (`:q` quits), and `Tab` completes the name |
| drag | select text; letting go copies it |
| double-click, triple-click | copy the word, or the whole line |

A copy goes into tmux's buffer and, through tmux, to your clipboard. If tmux's `copy-command` is set, aq also hands the copy to it, as tmux does with a copy-mode selection. Over SSH, where tmux's own clipboard writes do not always reach your terminal, a `copy-command` that writes the clipboard code to the terminal makes copies reach your own machine.

## Every card

| Key | What it does |
|---|---|
| `Space` | skip this card |
| `B` | move it to the back of the queue |

## Moving around, vim style

| Key | Move |
|---|---|
| `j` `k` | line |
| `Ctrl-d` `Ctrl-u` | half a page |
| `Ctrl-f` `Ctrl-b` | whole page |
| `gg` `G` | first or last line |
| `{` `}` or `[c` `]c` | previous or next change |
| `H` `L` or `[[` `]]` | previous or next file; `Tab` also goes to the next one (on a step card, between changes) |

## Review card

| Key | What it does |
|---|---|
| `c` | comment |
| `x` | delete comment |
| `s` | send comments |
| `a` | approve all |
| `d` | mark the file done |
| `u` | show done files again |
| `V` | range |
| `v` | split or unified view |
| `r` | whole branch or this round |
| `m` | Markdown as written, or as read |
| `f` | hide or show the file list |
| `e` | open the file at this line in your editor |
| `w` | what the line, or the `V` range, does, and what each function in it is |

## PR review

`R` opens the list of PRs from anywhere. On a PR's card, the review card keys work, and these:

| Key | What it does |
|---|---|
| `R` | list open PRs, or open one by number or link |
| `i` | read the PR's description |
| `D` | close the PR review |
| `s` | on someone else's PR, post the comments as a review |
| `a` `X` | on someone else's PR, post and approve, or post and request changes |
| `r` | on someone else's PR, check it out again |

## Step card

| Key | What it does |
|---|---|
| `y` | allow |
| `n` | reject with a reason |
| `e` | ask for a different change |
| `za` | fold |
| `zR` | unfold all |
| `w` `b` | word forward or back |
| `gd` | find the word in the project |
| `m` | raw input |

## Shell change card

| Key | What it does |
|---|---|
| `y` | keep the change |
| `u` | ask Claude to undo it |
| `v` | view |
| `f` | file list |

## Permission card

| Key | What it does |
|---|---|
| `y` | allow, on Haiku's summary (if there is none, once you have scrolled to the end of the request) |
| `n` | deny with a reason |
| `v` | show the whole request, or hide it again |
| `PgUp` `PgDn` | page |
| `G` | end |
| `g` | go to the session's window |

## Question card

| Key | What it does |
|---|---|
| `a` | approve (sends "Approved, carry on.") |
| `1`-`9` | send that saved reply; the replies are in [`config.toml`](configuration.md), and the keys row (`F3`) shows them |
| `d` | done for now: closes the card and sends nothing, so the session waits |
| `Enter` | reply in your own words |
| `x` | stash the card |
| `c` | copy every link and code on the card: web links, PR and issue numbers such as `#87` (as links into the session's GitHub repo), one-time codes such as `AB12-CD34`, commands in backticks (two words or more, starting with an installed program, and joined into one line if the reply broke them over two) and shell code blocks. A single word, a name, a file path or a sample ("like `ABCD-1234`") in backticks is left out. With more than one, a list opens with all of them ticked: `Space` ticks or unticks a row and copies what is ticked, `a` ticks all or none, `Enter` copies only the row under the cursor, and `!` types it in the project's shell, where it waits for `Enter`. Also on message, permission, choice and menu cards |
| `S` | the stashed questions: `Enter` brings one back, `x` drops it |
| `r` | read it fast |
| `g` | go to the session's window |

## Option menu

| Key | What it does |
|---|---|
| `1`-`9` | pick (or tick, where several apply) |
| `j` `k` + `Enter` | pick |
| `Space` | tick |
| `o` | answer in your own words |
| `u` | back a question |
| `x` | let the menu show in the session's window |
| `g` | the same, and go there |

## Menu card

A menu Claude Code draws itself, such as whether to trust a folder.

| Key | What it does |
|---|---|
| `1`-`9` | pick that option |
| `↑` `↓` (`j` `k`) and `Enter` | move to an option and pick it |
| `g` | go to the session's window |
| `x` | leave the menu to be answered in the window |

## Message card

| Key | What it does |
|---|---|
| `y` | send it |
| `e` | edit it first |
| `n` | drop it |
| `r` | read it fast |

## Quiz card

| Key | What it does |
|---|---|
| `Ctrl-S`, or `Enter` on an empty line | submit |
| `Esc` | put the box away |
| `Enter` | answer again after `Esc` |
| `m` | whole file |
| `y` | fine as is |
| `c` | ask for a fix |
| `e` | show the answer now |
| `r` | judge or generate again |
| `x` | dismiss a failed quiz |

## Fast reader

| Key | What it does |
|---|---|
| `Space` | pause or play |
| `↑` `↓` | speed |
| number, `Enter` | set the speed |
| `←` `→` | back or on ten words |
| `Home` | the start |
| `Esc` | close |

## Sessions view

| Key | What it does |
|---|---|
| `h` `l` (`j` `k`) | pick a session |
| `g` | go to its window |
| `Tab` | the session you last typed in; again for the one before |
| `Enter` | message it |
| `a` | approve: sends "Approved, carry on." |
| `1`-`9` | send that saved reply; the replies are in [`config.toml`](configuration.md), and the keys row (`F3`) shows them |
| `A` | message every session in its tmux session |
| `z` | zen mode: hide the tabs and show the session in the cards' column |
| `p` | ask it to open a PR |
| `m` | switch its model |
| `X` | restart it in its pane, on the same conversation |
| `F` | hand it over to another agent |
| `P` | switch its permission mode |
| `r` | read its last reply fast |
| `c` | copy every link and code in its last reply, and list them to choose from; `!` in the list types one in the project's shell |
| `C` | the session in a popup, with `/mcp` typed, to manage its MCP servers |
| `x` | close its pane |
| `Esc Esc` | stop it |
| `s` | push its queued message into its box now, while it works |
| `I` | stop it and send its queued message |
| `Ctrl-U` `Ctrl-D`, `PgUp` `PgDn`, wheel | scroll its screen back |
| `Home` | its oldest line |
| `G` `End` | back to the latest |

## Typing in a box

| Key | What it does |
|---|---|
| `Ctrl-U` | delete to the line start |
| `Ctrl-K` | delete to the line end |
| `Ctrl-W` | delete the word before |
| `Alt-Backspace` | the same, up to punctuation |
| `Ctrl-A` `Ctrl-E` | line start or end |
| `Alt-B` `Alt-F` | word back or forward |
| `Ctrl-P` `Ctrl-N` | the text of a box closed before, older or newer |

aq keeps the text of every box that closes, whether you sent it or not, so a long message closed by mistake is not lost. In any box, `Ctrl-P` puts the text typed before in its place, and each press goes one further back. `Ctrl-N` goes forward again, and past the newest it gives back what you were typing. aq keeps the last 10 texts across restarts; `typed_kept` in `F4` changes the number. Folder boxes and the PR filter keep none.

Pasting puts the text into the box. In a one-line box, line breaks become spaces, so a paste never sends the message. On a question card with no box open, a paste opens the reply box with the text in it. Anywhere else with no box open, aq ignores a paste, so pasted text never acts as keys.
