# Modes

Each project (git checkout) has one mode. `M` on a card from that project, or on its tab in the sessions view, moves it to the next mode:

review → step by step → quiz → peer → vibe → review

A project starts in vibe mode. To start every project in another mode, set `default_mode` in [`config.toml`](configuration.md), such as `default_mode = "review"`.

The tab shows the mode when it is not the default. A new mode applies from the session's next finished turn; the card on screen stays as it is.

| Mode | What needs you |
|---|---|
| Review | When a session finishes a turn, its diff becomes a [review card](cards/review.md). |
| Step by step | Each edit waits for you before it is applied, as a [step card](cards/step.md). A shell command that changed files becomes a [shell change card](cards/shell-change.md). |
| Quiz | When a session finishes, you explain pieces of its diff in your own words on a [quiz card](cards/quiz.md). |
| Peer | An agent from another provider reviews each finished turn and sends its comments back to the session. You see the change once it is approved, or when they cannot agree. |
| Vibe (the default) | Nothing is checked. A finished turn makes no card unless it asks you something. |

Outside vibe mode, a finished turn that asks nothing also makes a [your move card](cards/question.md), so each session that stopped gets its next step from the queue.

In every mode, permission prompts, questions, option menus, messages between sessions and [flagged actions](cards/flagged.md) still come to the queue.

## Choosing a mode

- **Review** suits most work: the session codes a whole turn, and you read the change and comment once.
- **Step by step** suits code where every change matters, such as a payments service. Each edit waits for a yes.
- **Quiz** checks that you understand a change before you build on it.
- **Peer** suits work you want checked before you look at it.
- **Vibe** suits throwaway scripts and experiments.

Step mode needs the aq hooks. Restart a session started before the hooks were added.

## Peer mode

A second model reviews what the first one wrote. The two always come from different providers: Codex reviews Claude, and Claude reviews Codex, Antigravity or pi. With pi, aq goes by who made the model it runs.

1. The session finishes a turn. If it asked you something, you answer first and the review waits for the next turn.
2. aq copies the files as they are and starts the reviewer in that copy. The session's tab shows `Codex reviewing`.
3. The reviewer approves, or its comments go straight to the session, which fixes each one or says why it disagrees.
4. The reviewer checks what changed since.

It ends in one of two cards:

- **Approved:** a [your move card](cards/question.md) with the reviewer's summary above the session's last message.
- **Still not agreed** after two rounds of comments: a [review card](cards/review.md) with the open comments on their lines. Delete the ones you disagree with, and `s` sends the rest.

Only the session changes files. The reviewer cannot write, and runs one at a time with the session: comments wait until the session is at its prompt, and if the files change during a review, that review is dropped and starts again on the new files.

`F4` sets the reviewer and the number of rounds. The reviewer needs `claude` or `codex` installed and logged in, and uses the model that program is set to. If there is no agent from another provider, or the review fails, you get a review card that says why.

A turn that only changes the project's version number, in `Cargo.toml`, `pyproject.toml` or `package.json` and its lock file, is not sent to the reviewer. You get the session's last message, with a line that says so. The project's check still runs.

Your code goes to the reviewer's provider as well as the session's. Each finished turn that changes files costs at least one review on that provider's plan. The reviewer reads code; it does not run tests. For that, give the project a check.

### A check before the review

`:check` and a command, on a card from the project or on its tab, sets what peer mode runs when a turn ends:

```
:check cargo test
```

- **It passes** (exit code 0): the change goes to the reviewer, and the approval says that the check passed.
- **It fails:** the end of its output goes straight to the session, and the reviewer is not asked. This uses one of the rounds. If it still fails after the last one, you get a review card that says so.
- **It cannot run,** because the command is not found or takes longer than 15 minutes: you get a review card that says why.

`:check` alone shows the project's check, and `:check off` removes it. To run several commands, join them: `:check cargo fmt --check && cargo test`.

aq runs the command with `sh` in the project's own folder, where its dependencies are installed. It stops the command if the session starts work again. Files that git ignores, such as build output, may change. If the command changes any other file, the check starts again, and after the third time the change comes to you.

The command runs as you, outside the agent's sandbox and without its permission prompts, and so does any code the agent wrote that the command calls. Set a check only where you would run the tests yourself without reading the change first.

Like the mode, a check belongs to one checkout. A git worktree of the same repo needs its own.

## Leaving vibe mode

The only way back from vibe mode is `M` on the project's tab in the sessions view, because vibe mode makes no cards to press `M` on.
