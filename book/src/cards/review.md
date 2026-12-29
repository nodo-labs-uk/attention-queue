# Review card

In review mode, when a session finishes a turn, its diff becomes a review card. You read the change, comment on lines, and send all the comments back to the session as one message, like a pull request review.

![A finished turn becomes a review card, and the comment goes back to the session](../media/review.svg)

To review a pull request instead, press `R`: see [PR review](pr-review.md).

## Keys

| Key | What it does |
|---|---|
| `c` | comment on the line, or on the range you picked with `V` |
| `x` | delete the comment under the cursor |
| `s` | send every comment to the session as one message |
| `a` | approve the lot |
| `d` | mark the file done: it is ticked and skipped |
| `u` | show done files again |
| `V` | start a range of lines |
| `v` | split or unified view |
| `r` | the whole branch, or only this round |
| `m` | Markdown as written, or as read (the default) |
| `f` | hide or show the file list, for a wider diff (remembered). Hidden, a mark per file stays at the left: `✓` done, `●` on screen, `○` still to review |
| `e` | open the file at this line in `$VISUAL` or `$EDITOR`, in a popup; `Ctrl-Q` or quitting the editor closes it |
| `w` | what the line does, or the range you picked with `V` (see below) |

Moving: `j` `k` by line, `]c` `[c` by change, `H` `L` or `Tab` by file.

## What does this code do?

Pick the lines with `V` and press `w`. Claude Haiku says in a sentence or two what they do, then gives a line on each function, method or type in them that you may not know: what it does, what it gives back, and where it is defined.

It searches the project for its own functions, so those definitions come from the code and its comments. For a library it goes by what it knows of the documentation, and writes "not sure" when it is not. It has no access to the web. An answer takes about ten seconds.

Your range stays picked, so after `Esc` you can press `c` to comment on it. With Codex as your only agent, its small model answers.

## Rounds

Each time a session finishes a turn, aq starts a new round for that project. By default the card shows only what changed in this round. `r` switches to the whole branch, which helps when a fix touches code from an earlier round.

## Files that change while you read

If the files changed after the card's diff was made, for example because you edited one or another session works in the same folder, `a` does not approve. The card shows the files as they are now, and `a` approves those. If they keep changing, the third `a` approves all the same.

The check is made when the approval goes to a waiting session. If the session is already working again, nothing is sent, and its next review shows what changed.

## Markdown

Markdown files (plans, specs, READMEs) show as read: headings, bold, code and bullets are styled and their marks hidden. `m` shows the file as written.

## Comments survive a restart

Unsent comments are saved. If aq restarts, they come back on the next review card for the same project and round.

## A question in the same turn

If the turn ended with a question as well as a diff, the question shows on the review card, and sending your comments answers it.
