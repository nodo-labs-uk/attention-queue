# Login

When a session says it is logged out, it becomes a card with what the agent says. It works for Claude Code, Codex, Antigravity and pi. aq reads it from the session's screen, so it also catches an agent that asks you to sign in before it starts.

| Key | What it does |
|---|---|
| `Enter` | log in: the agent's own login command runs in a window over aq |
| `F` | hand the work to [another agent](../sessions.md#handing-a-session-over), with the conversation so far |
| `g` | go to the session's window |
| `x` | log in there yourself: the card goes, and comes back only if the session asks again later |

One login serves every session of that agent. Once you are logged in, each of them that asked restarts in its own pane, on the same conversation. If its last turn failed because of the login, aq tells it to carry on with your last message. A session with text typed in its box is not restarted, so you do not lose the text: press `X` on it when you are ready.

If you close the window or the login fails, nothing restarts and the card stays.

`:login` does the same without a card, for example to switch accounts. It logs in to the agent of the picked session, or with none open, to the agent new sessions start with. Sessions that did not ask for a login are not restarted: `X` restarts one that still uses the old account.

| Agent | Command | Over SSH or with no display |
|---|---|---|
| Claude Code | `claude auth login` | the same: open the link it prints and paste the code |
| Codex | `codex login` | `codex login --device-auth` |
| Antigravity | `agy login` | `agy login --no-browser` |
| pi | `pi auth login <provider>` | `pi auth login <provider> --no-browser` |

pi has a login for each provider. aq takes the provider from pi's error, and asks you for it when the error names none.

`claude auth login` signs in with a Claude subscription. For an Anthropic Console account, press `g` and type `/login` in the session, or run `claude auth login --console` in a shell (`!`).
