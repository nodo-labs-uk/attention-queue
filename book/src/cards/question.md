# Question, your move and option menu

## Question and your move cards

When a session ends its turn by asking you something, such as approving a draft or choosing between two ways, its last message becomes a question card. If a message of yours is already waiting to go to that session, it answers the question, so no card comes up.

The card reads the message's Markdown: headings, bold, code, lists and quotes show as style, and a table shows as lined-up columns as wide as the card, with long cells wrapped inside their column.

A turn that ends without a question still waits for you, so its last message becomes a "Your move" card with the same keys. Work through the queue and every session that finished gets its next step, with no need to go through the tabs. `Space` leaves one for later. In a vibe project only real questions come up as cards.

![A session asks to approve a PR draft and a approves it; then Claude's option menu is answered from a card](../media/questions.svg)

| Key | What it does |
|---|---|
| `a` | approve: sends "Approved, carry on." (on a question, only when it asks for a go-ahead or names its own pick) |
| `1`-`9` | send that saved reply; the replies are in [`config.toml`](../configuration.md), and the keys row (`F3`) shows them |
| `d` | done for now: closes the card and sends nothing, so the session waits until you message it |
| `Enter` | reply in your own words; Claude's suggested next prompt shows in lighter text, and `Tab` or `Ctrl-F` fills it in |
| `T` | [TL;DR](../tools.md#side-questions): Haiku sums up the session's latest turn |
| `x` | stash the card |
| `c` | copy every link and code on the card: web links, PR and issue numbers such as `#87` (as links into the session's GitHub repo), one-time codes such as `AB12-CD34`, commands in backticks (two words or more, starting with an installed program, and joined into one line if the reply broke them over two) and shell code blocks. A single word, a name, a file path or a sample ("like `ABCD-1234`") in backticks is left out. With more than one, a list opens with all ticked: `Space` ticks or unticks and copies what is ticked, `Enter` copies only the row under the cursor, `!` types it in the project's shell, where it waits for `Enter` |
| `r` | [read it fast](../tools.md#fast-reading), a word at a time |
| `g` | go to the session's window |
| `j` `k` | scroll |

## One item at a time

A reply often leaves you several things at once: a decision, a question only you can answer, and a command to run yourself. aq asks Claude Haiku to list them, in the reply's order, when the card comes up. A "Still open:" or "Next:" list counts as the agent's own work, unless the reply says that you do an entry or that the agent waits on you for it. If it finds two or more, each item gets a card of its own, one at a time, with the item and its choices in the middle of the card. Under the item, a dim line says what you need to know to settle it, such as what a pull request changes. Haiku reads the last two turns of the session for it, so it can use an earlier reply that described the work. The heading says which it is ("Decision 2 of 4"), with a mark for each item, answered or not.

Every kind has the same layout: a coloured tag, a line on what it asks of you, the item, and its choices. The colour marks the kind on the tag, the marks in the heading and the chosen row.

| Tag | What it asks | Choices |
|---|---|---|
| `DECISION` (yellow) | your call: pick one of its options, or yes or no | its options, or Yes and No |
| `QUESTION` (purple) | something only you know | your own words |
| `TO DO` (orange) | an action for you to do yourself, such as run a command or log in | Done and Not done yet |

The colours are those of the Tokyo Night theme; other themes use their own. It takes a few seconds; until then the card works as usual and its title says it is listing them. A reply under 200 characters is not sent to Haiku.

![A reply leaves three things to do: each becomes a card of its own, answered with j/k and Enter, in your own words, and y; the last answer sends all three as one message](../media/items.svg)

| Key | What it does |
|---|---|
| `j` `k` | move between the choices: the options the reply gives, or yes and no on a decision, done and not yet on something for you to do, and last "In my own words…". A question with no options has only that row |
| `Enter` | pick the choice; on "In my own words…", type your answer |
| `o` | answer in your own words, whatever the choice. An answer that ends in "?" is asked as a question, as `?` does |
| `?` | ask about the item. Haiku answers in the card, from the reply and the session's last eight turns, and it can read the project's files, such as an issue's spec or a plan. The session never sees the question. The answer appears as it is written, a few seconds after you ask, or longer when Haiku reads files |
| `A` | ask the item's last question again, of the session's own model, which knows the whole session. It takes longer |
| `y` `n` | yes or no (done or not yet) at once |
| `h` `l` | the item before or the next one; `←` `→` and `s` do the same |
| `v` | show the whole reply, with the card's usual keys; `v` again comes back to the list |

A question about an item stays in the card, under the item, so the session is not interrupted and does not ask its own question again. Haiku answers from the session, the project's files and its own technical knowledge, not only from what the card says. If the answer depends on something it cannot know, it gives the answer for each case. If it cannot answer at all, the card says "Not in the session or the project" in one line, and `A` asks the session's own model.

Your answer to the last item sends every answer to the session as one message, numbered as the items are; a skipped item says "No answer yet." To check them first, move past the last item with `l`: the card lists your answers, and `Enter` sends them. `d`, `x`, `g`, `a`, `c` and `r` work as on any question card.

## Stashed questions

`x` puts a question aside without answering it. The top bar shows how many are stashed, and `S` lists them:

| Key | What it does |
|---|---|
| `Enter` | bring the question back to the front of the queue |
| `x` | drop it |
| `j` `k` | choose |
| `Esc` | close the list |

A stashed question goes once its session moves on.

## Option menu

When Claude asks with its own menu of options (its `AskUserQuestion` tool), the `PreToolUse` hook catches the menu before it shows, and the card lists the options. The answer goes back through the hook, so nothing is typed into the session.

| Key | What it does |
|---|---|
| `1`-`9` | pick an option |
| `j` `k` and `Enter` | the same |
| `Space` or `1`-`9` | tick an option, where several apply; `Enter` answers |
| `o` | answer in your own words |
| `T` | [TL;DR](../tools.md#side-questions): Haiku sums up the session's latest turn |
| `u` | back a question |
| `x` | let the menu show in the session's window instead |
| `g` | the same, and go there |

This needs `AskUserQuestion` in the `PreToolUse` hook's matcher. The hooks in `contrib/settings-hooks.json` have it.

## Flagged questions and menus

A question or menu that leads to a [flagged action](flagged.md), such as merging a PR or pushing, carries a band too, so you see the stakes before you choose. When the text mentions a PR, an issue, a merge, a push or the like, the card keeps one row, `Checking whether this involves others…`, while Haiku and `gh` look. If it is flagged, the row becomes the band above the text; if not, the row goes.

You can answer while the check runs, and an answer never approves the action. Each action that follows is held on its own card.
