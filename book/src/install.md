# Install

## Let Claude do it

Paste this into Claude Code:

```text
Set up aq (https://github.com/nodo-labs-uk/attention-queue) for me.

1. Install it: download the build for my machine (aq-x86_64-linux,
   aq-aarch64-macos or aq-x86_64-macos, as .tar.gz) from the latest release
   (https://github.com/nodo-labs-uk/attention-queue/releases/latest), or
   clone the repo and run `cargo install --path .`.
   Make sure `aq` is on my PATH and `aq --help` runs.
2. Add the three hooks from contrib/settings-hooks.json to
   ~/.claude/settings.json. Back the file up first. Merge them into the
   existing PreToolUse, PostToolUse and PermissionRequest arrays, keeping
   every hook already there, and skip any that are already present. Show me
   the diff before saving.
3. Check that tmux is installed, and tell me which running Claude sessions
   need a restart to pick up the hooks.

Don't change anything else.
```

## By hand

1. Get the binary. The install script picks the build for your machine, checks its checksum, puts `aq` in `~/.local/bin` and then runs `aq setup` (step 2):

   ```sh
   curl -fsSL https://raw.githubusercontent.com/nodo-labs-uk/attention-queue/main/install.sh | sh
   ```

   `AQ_INSTALL_DIR` sets another folder, and `AQ_NO_SETUP=1` skips `aq setup`. You can read the script first at [install.sh](https://raw.githubusercontent.com/nodo-labs-uk/attention-queue/main/install.sh).

   Or take it from the [latest release](https://github.com/nodo-labs-uk/attention-queue/releases/latest) yourself:

   ```sh
   f=aq-x86_64-linux   # or aq-aarch64-macos, aq-x86_64-macos
   curl -fsSL https://github.com/nodo-labs-uk/attention-queue/releases/latest/download/$f.tar.gz | tar xz
   mkdir -p ~/.local/bin && install $f/aq ~/.local/bin/
   ```

   or build it from source:

   ```sh
   git clone https://github.com/nodo-labs-uk/attention-queue
   cd attention-queue
   cargo install --path .
   ```

2. Run `aq setup`. It shows the hooks it would add for each agent you have (Claude Code, Codex, Antigravity, pi), asks before it writes, and keeps your old file beside the new one as `<file>.before-aq`. `aq setup --yes` writes without asking. The tour's second page offers the same with `a`.

   To do it by hand instead, add the hooks to `~/.claude/settings.json`. The three hooks are in [`contrib/settings-hooks.json`](https://github.com/nodo-labs-uk/attention-queue/blob/main/contrib/settings-hooks.json), and [Hooks](hooks.md) explains each one.

   > **Warning:** merge them into your existing `PreToolUse`, `PostToolUse` and `PermissionRequest` arrays. If you replace the arrays, your other hooks stop running.

3. Restart any Claude sessions that were running before you added the hooks. A session reads its hooks when it starts.

4. For PR review and the checks on GitHub actions, install `gh` and log in with `gh auth login`. The permission card's Haiku summary uses your own `claude` login.

5. Run `aq` in a tmux window of its own.

## Check it works

- `aq --help` prints the commands.
- In aq, the sessions view shows a tab for each Claude session in tmux.
- Switch a project to step mode (`M` twice) and ask its session to edit a file. A step card shows the edit before it is applied.

## Update

Download the new release, or run `git pull` and `cargo install --path .` again. Then quit aq with `Q` and start it again. Sessions keep running while aq restarts; a hook that fires while aq is down gets no answer, so Claude carries on as normal.
