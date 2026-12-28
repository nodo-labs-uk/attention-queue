#!/usr/bin/env python3
"""Records the README's demos as animated SVGs, with nothing but the
standard library, tmux and a debug build of aq.

Each scene runs aq in a private tmux server next to fake agents
(`fake-agent`) working in throwaway git repos, with `fake-claude` standing in
for `claude -p`. Keys go in with `send-keys`; the aq pane is read with
`capture-pane -e` every 0.1 s, and the frames become one SVG whose CSS
animation steps through them. Nothing touches your own tmux server, config
or Claude login.

usage: demo/record.py [scene ...]     (default: every scene)
"""

import html
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unicodedata
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
OUT = ROOT / "docs" / "media"
AQ = ROOT / "target" / "debug" / "aq"
COLS, ROWS = 120, 30
SESSION_ID = "6f1d2c4e-8a3b-4c5d-9e7f-0a1b2c3d4e5f"

# The ghostty theme's colours, for text drawn in the terminal's defaults.
FG, BG = "#ffffff", "#282c34"

LIMITER_OLD = '''"""Rate limiting for the public API."""

import time


class Limiter:
    def __init__(self, per_minute):
        self.per_minute = per_minute
        self.calls = []

    def allow(self, key):
        now = time.time()
        self.calls = [t for t in self.calls if now - t < 60]
        if len(self.calls) >= self.per_minute:
            return False
        self.calls.append(now)
        return True
'''

LIMITER_NEW = '''"""Rate limiting for the public API."""

import threading
import time


class Limiter:
    """A token bucket per key: bursts up to `burst`, then `per_minute`."""

    def __init__(self, per_minute, burst=10):
        self.rate = per_minute / 60
        self.burst = burst
        self.buckets = {}
        self.lock = threading.Lock()

    def allow(self, key):
        now = time.monotonic()
        with self.lock:
            tokens, last = self.buckets.get(key, (self.burst, now))
            tokens = min(self.burst, tokens + (now - last) * self.rate)
            if tokens < 1:
                self.buckets[key] = (tokens, now)
                return False
            self.buckets[key] = (tokens - 1, now)
            return True
'''

TEST_OLD = '''from limiter import Limiter


def test_blocks_after_limit():
    lim = Limiter(per_minute=2)
    assert lim.allow("a") and lim.allow("a")
    assert not lim.allow("a")
'''

TEST_NEW = '''from limiter import Limiter


def test_burst_then_blocks():
    lim = Limiter(per_minute=60, burst=2)
    assert lim.allow("a") and lim.allow("a")
    assert not lim.allow("a")


def test_keys_have_their_own_bucket():
    lim = Limiter(per_minute=60, burst=1)
    assert lim.allow("a") and lim.allow("b")
'''

API_TALK = """\033[1m❯ the API's rate limit is one shared window; make it a token bucket per key\033[0m

● I'll replace the sliding window in limiter.py with a token bucket per
  key, keeping the per_minute argument, and update the tests.

● Update(limiter.py)
  ⎿  Updated limiter.py with 14 additions and 9 removals

● Bash(python -m pytest -q)
  ⎿  2 passed in 0.03s

● Done: each key now gets its own bucket of 10 that refills at per_minute.
"""

WEB_TALK = """\033[1m❯ the signup form loses its state on a validation error\033[0m

● Reading src/signup/Form.tsx…

● Update(src/signup/Form.tsx)
  ⎿  Updated src/signup/Form.tsx with 6 additions and 2 removals
"""

DOCS_TALK = """\033[1m❯ add a page on the new export format\033[0m

● Added docs/export.md and linked it from the index. The examples use
  the sample file in fixtures/, and the page builds without warnings.
"""


def run(*args, cwd=None, env=None, check=True, inp=None):
    r = subprocess.run(args, cwd=cwd, env=env, input=inp, capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"{args}: {r.stderr}")
    return r.stdout


def git(repo, *args):
    run("git", "-C", str(repo), "-c", "user.name=demo", "-c", "user.email=demo@example.com", *args)


# Every World made, so a failed scene still gets its tmux server shut down.
WORLDS = []


class World:
    """A private tmux server with fake agents and aq, removed on close."""

    def __init__(self, agents, modes=None, client=False, tour=False, gh=False, codex=False):
        WORLDS.append(self)
        self.client = None
        self.tmp = tempfile.TemporaryDirectory()
        base = Path(self.tmp.name).resolve()
        os.chmod(base, 0o700)
        self.base = base
        self.socket = f"aqdemo-{os.getpid()}"
        self.aq_socket = base / "run" / "aq.sock"
        (base / "run").mkdir(mode=0o700)
        (base / "config" / "aq").mkdir(parents=True)
        bin_dir = base / "bin"
        bin_dir.mkdir()
        (bin_dir / "claude").symlink_to(HERE / "fake-claude")
        if codex:
            (bin_dir / "codex").symlink_to(HERE / "fake-codex")
        if gh:
            (bin_dir / "gh").symlink_to(HERE / "fake-gh")
        conf = base / "tmux.conf"
        conf.write_text("set -g status off\nset -g escape-time 10\n"
                        "set -g default-terminal tmux-256color\n")
        listing = []
        self.panes = {}
        for i, a in enumerate(agents):
            repo = base / a["name"]
            repo.mkdir()
            git(repo, "init", "-q", "-b", "main")
            for path, text in a.get("before", {}).items():
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                (repo / path).write_text(text)
            git(repo, "add", "-A")
            git(repo, "commit", "-qm", "start", "--allow-empty")
            for path, text in a.get("after", {}).items():
                (repo / path).write_text(text)
            talk = base / f"{a['name']}.talk"
            talk.write_text(a["talk"])
            replies = base / f"{a['name']}.replies"
            replies.write_text("\n".join(a.get("replies", [])) + "\n")
            cmd = f"{HERE / 'fake-agent'} {talk} {replies}"
            if i == 0:
                self.tmux("-f", str(conf), "new-session", "-d", "-s", "demo", "-n", a["name"],
                          "-x", str(COLS), "-y", str(ROWS), "-c", str(repo), cmd)
            else:
                self.tmux("new-window", "-d", "-t", "demo", "-n", a["name"], "-c", str(repo), cmd)
            pane, pid = self.tmux("display-message", "-p", "-t", f"demo:{a['name']}",
                                  "#{pane_id} #{pane_pid}").split()
            self.panes[a["name"]] = pane
            if a.get("waiting"):
                self.wait(a["name"], True)
            listing.append({"pid": int(pid), "cwd": str(repo), "kind": "interactive",
                            "sessionId": SESSION_ID if i == 0 else f"{SESSION_ID[:-1]}{i}",
                            "name": a["name"], "status": "idle"})
            if mode := (modes or {}).get(a["name"]):
                modes_toml = f'{json.dumps(str(repo))} = "{mode}"\n'
                with open(base / "config" / "aq" / "config.toml", "a") as f:
                    f.write(modes_toml)
        cfg = base / "config" / "aq" / "config.toml"
        body = cfg.read_text() if cfg.exists() else ""
        tour = "false" if tour else "true"
        # Review by default, so a finished turn comes up as a review card.
        cfg.write_text(f'theme = "ghostty"\ntutorial_done = {tour}\ndefault_mode = "review"\n\n'
                       '[modes]\n' + body)
        (base / "agents.json").write_text(json.dumps(listing))
        self.repos = {a["name"]: base / a["name"] for a in agents}
        env = {
            "AQ_SOCKET": self.aq_socket,
            "AQ_AGENTS_JSON": base / "agents.json",
            "XDG_CONFIG_HOME": base / "config",
            "XDG_STATE_HOME": base / "state",
            "XDG_RUNTIME_DIR": base / "run",
            # No notifications on the desktop this runs on.
            "DISPLAY": "",
            "WAYLAND_DISPLAY": "",
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            # Transcripts and the `!` shell's startup files come from here.
            "HOME": base,
        }
        # tmux runs the command through your shell, whose startup files may
        # put the real `claude` back in front; `env` sets PATH after them.
        args = ["new-window", "-d", "-t", "demo", "-n", "aq", "env"]
        args += [f"{k}={v}" for k, v in env.items()]
        self.tmux(*args, str(AQ))
        self.aq = self.tmux("display-message", "-p", "-t", "demo:aq", "#{pane_id}").strip()
        self.wait_for("aq's socket", lambda: self.aq_socket.exists())
        # A popup needs a client to show on: one attached through a pty.
        if client:
            env = {k: v for k, v in os.environ.items() if k not in ("TMUX", "TMUX_PANE")}
            self.client = subprocess.Popen(
                ["script", "-qfec", f"stty cols {COLS} rows {ROWS}; "
                 f"exec tmux -L {self.socket} attach -t demo:aq", "/dev/null"],
                stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                env=env)
            self.wait_for("a client", lambda: self.tmux("list-clients").strip())
        # A pane laid over aq's frames where tmux draws a popup: (pane, title).
        self.overlay = None
        # A line of text under the terminal saying what is going on.
        self.caption = None
        # The pane recorded instead of aq's, once aq has switched to it.
        self.shown = None
        # The keys pressed, as (time, label), for the keycap under the frame.
        self.pressed = []
        self.said_at = 0.0

    def tmux(self, *args):
        env = {k: v for k, v in os.environ.items() if k not in ("TMUX", "TMUX_PANE")}
        return run("tmux", "-L", self.socket, *args, env=env)

    def screen(self):
        return self.tmux("capture-pane", "-p", "-e", "-t", self.shown or self.aq)

    def wait_for(self, what, test, timeout=20):
        end = time.time() + timeout
        while not test():
            if time.time() > end:
                raise TimeoutError(f"waiting for {what}:\n"
                                   f"{self.tmux('capture-pane', '-p', '-t', self.aq)}")
            time.sleep(0.05)

    def see(self, text, timeout=20):
        self.wait_for(repr(text), lambda: text in self.tmux("capture-pane", "-p", "-t", self.aq),
                      timeout)

    def wait(self, agent, waiting):
        """Marks the agent waiting at its prompt, as Claude Code's hook does."""
        pane = self.panes[agent]
        if waiting:
            self.tmux("set-option", "-p", "-t", pane, "@claude_waiting", "1")
        else:
            self.tmux("set-option", "-p", "-u", "-t", pane, "@claude_waiting")

    def keys(self, *keys, gap=0.6, does=""):
        """Presses each key; `does` says what it does, beside the keycap."""
        for k in keys:
            self.pressed.append((time.time(), key_label(k), does))
            self.tmux("send-keys", "-t", self.aq, k)
            time.sleep(gap)

    def say(self, caption, read=2.5):
        """Puts up a caption and leaves it time to be read before what it
        describes happens."""
        self.caption = caption
        # A key pressed for the step before does not stay up beside it.
        self.said_at = time.time()
        time.sleep(read)

    def keycast(self, now):
        """The keys just pressed, as the keycap shows them: presses less than
        KEY_RUN apart run together, a repeat counts up, and the run stays up
        KEY_SHOW after its last press. Returns (label, does) or None."""
        if not self.pressed or now - self.pressed[-1][0] > KEY_SHOW:
            return None
        if self.pressed[-1][0] < self.said_at:
            return None
        run = [self.pressed[-1]]
        for p in reversed(self.pressed[:-1]):
            if run[0][0] - p[0] > KEY_RUN:
                break
            run.insert(0, p)
        groups = []
        for _, label, _ in run:
            if groups and groups[-1][0] == label:
                groups[-1][1] += 1
            else:
                groups.append([label, 1])
        label = "  ".join(l if n == 1 else f"{l} ×{n}" for l, n in groups[-2:])
        return label, run[-1][2]

    def type(self, text, delay=0.035):
        for c in text:
            self.tmux("send-keys", "-t", self.aq, "-l", c)
            time.sleep(delay)

    def hook(self, event, payload):
        """`aq hook <event>` as Claude Code would run it; join for its reply."""
        env = dict(os.environ, AQ_SOCKET=str(self.aq_socket))
        env.pop("TMUX_PANE", None)
        p = subprocess.Popen([str(AQ), "hook", event, "--deadline-secs", "60"], env=env,
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        p.stdin.write(json.dumps(payload))
        p.stdin.close()
        return p

    def close(self):
        if self in WORLDS:
            WORLDS.remove(self)
        subprocess.run(["tmux", "-L", self.socket, "kill-server"], capture_output=True)
        if self.client:
            self.client.kill()
            self.client.wait()
        self.tmp.cleanup()


class Recorder:
    def __init__(self, world):
        self.world, self.frames, self.stop = world, [], threading.Event()
        self.thread = threading.Thread(target=self.loop, daemon=True)

    def loop(self):
        start = time.time()
        while not self.stop.is_set():
            s = self.world.screen()
            if self.world.overlay:
                pane, title = self.world.overlay
                popup = self.world.tmux("capture-pane", "-p", "-e", "-t", pane)
                s = composite(s, popup, title)
            caption = self.world.caption
            key = self.world.keycast(time.time())
            if not self.frames or self.frames[-1][1:] != (s, caption, key):
                self.frames.append((time.time() - start, s, caption, key))
            time.sleep(0.1)
        self.end = time.time() - start

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.stop.set()
        self.thread.join()


# ---- turning frames into an SVG ------------------------------------------

PALETTE = ["#000000", "#cd3131", "#0dbc79", "#e5e510", "#2472c8", "#bc3fbc", "#11a8cd", "#e5e5e5",
           "#666666", "#f14c4c", "#23d18b", "#f5f543", "#3b8eea", "#d670d6", "#29b8db", "#ffffff"]


def colour_256(n):
    if n < 16:
        return PALETTE[n]
    if n < 232:
        n -= 16
        steps = [0, 95, 135, 175, 215, 255]
        return "#%02x%02x%02x" % (steps[n // 36], steps[n // 6 % 6], steps[n % 6])
    v = 8 + (n - 232) * 10
    return "#%02x%02x%02x" % (v, v, v)


def sgr(params, st):
    ps = [int(p) if p else 0 for p in params.split(";")] if params else [0]
    i = 0
    while i < len(ps):
        p = ps[i]
        if p == 0:
            st.update(fg=None, bg=None, bold=False, dim=False, italic=False, under=False, rev=False)
        elif p == 1:
            st["bold"] = True
        elif p == 2:
            st["dim"] = True
        elif p == 3:
            st["italic"] = True
        elif p == 4:
            st["under"] = True
        elif p == 7:
            st["rev"] = True
        elif p == 22:
            st["bold"] = st["dim"] = False
        elif p == 23:
            st["italic"] = False
        elif p == 24:
            st["under"] = False
        elif p == 27:
            st["rev"] = False
        elif p in (38, 48):
            key = "fg" if p == 38 else "bg"
            if i + 1 < len(ps) and ps[i + 1] == 2:
                st[key] = "#%02x%02x%02x" % tuple(ps[i + 2:i + 5])
                i += 4
            elif i + 1 < len(ps) and ps[i + 1] == 5:
                st[key] = colour_256(ps[i + 2])
                i += 2
        elif p == 39:
            st["fg"] = None
        elif p == 49:
            st["bg"] = None
        elif 30 <= p <= 37:
            st["fg"] = PALETTE[p - 30]
        elif 90 <= p <= 97:
            st["fg"] = PALETTE[p - 82]
        elif 40 <= p <= 47:
            st["bg"] = PALETTE[p - 40]
        elif 100 <= p <= 107:
            st["bg"] = PALETTE[p - 92]
        i += 1


def cells(line):
    """(column, char, width, style) for each printed character."""
    st = dict(fg=None, bg=None, bold=False, dim=False, italic=False, under=False, rev=False)
    out, col, i = [], 0, 0
    while i < len(line):
        c = line[i]
        if c == "\x1b" and i + 1 < len(line) and line[i + 1] == "[":
            j = i + 2
            while j < len(line) and not line[j].isalpha():
                j += 1
            if j < len(line) and line[j] == "m":
                sgr(line[i + 2:j], st)
            i = j + 1
            continue
        if unicodedata.combining(c):
            i += 1
            continue
        w = 2 if unicodedata.east_asian_width(c) in "WF" else 1
        fg, bg = st["fg"] or FG, st["bg"] or BG
        if st["rev"]:
            fg, bg = bg, fg
        out.append((col, c, w, (fg, bg, st["bold"], st["dim"], st["italic"], st["under"])))
        col += w
        i += 1
    return out


FS, CW, LH, PAD = 14, 8.43, 18, 12


def row_svg(line):
    parts = []
    cs = cells(line)
    # Backgrounds, merged into runs.
    k = 0
    while k < len(cs):
        col, _, w, style = cs[k]
        bg, end = style[1], col + w
        j = k + 1
        while j < len(cs) and cs[j][3][1] == bg:
            end = cs[j][0] + cs[j][2]
            j += 1
        if bg != BG:
            parts.append(f'<rect x="{col * CW:.1f}" width="{(end - col) * CW:.1f}" '
                         f'height="{LH}" fill="{bg}"/>')
        k = j
    # Text, in runs of one style; each run pinned to its columns.
    k = 0
    while k < len(cs):
        col, _, _, style = cs[k]
        j, text, end = k, "", col
        while j < len(cs) and cs[j][3][0] == style[0] and cs[j][3][2:] == style[2:]:
            text += cs[j][1]
            end = cs[j][0] + cs[j][2]
            j += 1
        k = j
        if not text.strip():
            continue
        lead = len(text) - len(text.lstrip(" "))
        text = text.strip(" ")
        x = (col + lead) * CW
        fg, _, bold, dim, italic, under = style
        attrs = f'x="{x:.1f}" y="{FS}" fill="{fg}"'
        if bold:
            attrs += ' font-weight="bold"'
        if dim:
            attrs += ' fill-opacity="0.6"'
        if italic:
            attrs += ' font-style="italic"'
        if under:
            attrs += ' text-decoration="underline"'
        width = sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in text)
        if width > 1:
            attrs += f' textLength="{width * CW:.1f}" lengthAdjust="spacingAndGlyphs"'
        parts.append(f"<text {attrs}>{html.escape(text, quote=False)}</text>")
    return "".join(parts)


CAPTION_FS, CAPTION_H, CAPTION_CW = 24, 92, 11.6
# The keycap at the right of the bar under the frame, with what it does
# written to its left.
KEY_FS, KEY_H, KEY_CW = 40, 66, 24.1
DOES_FS, DOES_CW = 22, 11.5
# Presses closer than KEY_RUN seconds show together; a run stays KEY_SHOW.
KEY_RUN, KEY_SHOW = 0.8, 2.4
KEY_NAMES = {"Enter": "Enter", "Escape": "Esc", "Space": "Space", "BSpace": "Backspace",
             "Tab": "Tab", "BTab": "Shift-Tab", "Up": "↑", "Down": "↓", "Left": "←",
             "Right": "→", "PPage": "PgUp", "NPage": "PgDn", "Home": "Home", "End": "End"}


def key_label(k):
    """A tmux key name as a person would write it: C-t is Ctrl-T."""
    if k in KEY_NAMES:
        return KEY_NAMES[k]
    if k.startswith("C-"):
        return "Ctrl-" + key_label(k[2:]).upper()
    if k.startswith("M-"):
        return "Alt-" + key_label(k[2:])
    return k


def keycap(key, y):
    """The keycap for `key`, a (label, does) pair, right-aligned in the bar
    whose top is `y`, with what the key does to its left."""
    label, does = key
    w = len(label) * KEY_CW + 40
    x = COLS * CW - w
    top = y + (CAPTION_H - KEY_H) / 2
    out = (f'<rect x="{x:.0f}" y="{top:.0f}" width="{w:.0f}" height="{KEY_H}" rx="10" '
           f'fill="#3a3f4b" stroke="#f0c674" stroke-width="3"/>'
           f'<text class="key" x="{x + w / 2:.0f}" y="{top + KEY_H / 2 + 14:.0f}">'
           f'{html.escape(label, quote=False)}</text>')
    if does:
        out += (f'<text class="does" x="{x - 16:.0f}" y="{top + KEY_H / 2 + 8:.0f}">'
                f'{html.escape(does, quote=False)}</text>')
    return out


def key_width(key):
    """How much of the bar the keycap and its words take, from the right."""
    label, does = key
    return len(label) * KEY_CW + 40 + (len(does) * DOES_CW + 16 if does else 0)


def to_svg(frames, total, hold=4.0, max_idle=2.5):
    # Long waits are cut short; the last frame stays up a while before looping.
    times, t, prev = [], 0.0, 0.0
    for at, *_ in frames:
        t += min(at - prev, max_idle)
        prev = at
        times.append(t)
    duration = times[-1] + hold
    barred = any(c or k for *_, c, k in frames)
    w = COLS * CW + 2 * PAD
    h = ROWS * LH + 2 * PAD + (CAPTION_H if barred else 0)
    rows, defs, uses = {}, [], []
    for i, (_, screen, caption, key) in enumerate(frames):
        lines = screen.split("\n")[:ROWS]
        frame = []
        for r, line in enumerate(lines):
            if not line.strip("\x1b[0m "):
                continue
            if line not in rows:
                rows[line] = f"r{len(rows)}"
                defs.append(f'<g id="{rows[line]}">{row_svg(line)}</g>')
            frame.append(f'<use href="#{rows[line]}" y="{r * LH}"/>')
        if caption:
            # Left-aligned, so the words never run under the keycap.
            if key and len(caption) * CAPTION_CW + 24 > COLS * CW - key_width(key):
                print(f"  warning: caption runs under the keycap {key}: {caption}")
            frame.append(f'<text class="cap" x="4" y="{ROWS * LH + PAD + CAPTION_H / 2 + 8:.0f}">'
                         f'{html.escape(caption, quote=False)}</text>')
        if key:
            frame.append(keycap(key, ROWS * LH + PAD))
        uses.append(f'<g transform="translate(0 {i * h})">{"".join(frame)}</g>')
    keys = []
    for i, t in enumerate(times):
        keys.append(f"{t / duration * 100:.3f}%{{transform:translateY({-i * h}px)}}")
    keys.append(f"100%{{transform:translateY({-(len(frames) - 1) * h}px)}}")
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="{w:.0f}" height="{h:.0f}" viewBox="0 0 {w:.0f} {h:.0f}">
<style>
text{{font-family:"JetBrains Mono","DejaVu Sans Mono",Menlo,Consolas,monospace;font-size:{FS}px;white-space:pre}}
.cap{{font-family:-apple-system,"Segoe UI",Helvetica,Arial,sans-serif;font-size:{CAPTION_FS}px;fill:#f2f2f2}}
.key{{font-size:{KEY_FS}px;font-weight:bold;fill:#f0c674;text-anchor:middle}}
.does{{font-family:-apple-system,"Segoe UI",Helvetica,Arial,sans-serif;font-size:{DOES_FS}px;fill:#f0c674;text-anchor:end}}
.film{{animation:play {duration:.2f}s step-end infinite}}
@keyframes play{{{"".join(keys)}}}
</style>
<defs>{"".join(defs)}</defs>
<rect width="100%" height="100%" rx="8" fill="{BG}"/>
{f'<rect y="{ROWS * LH + 2 * PAD}" width="100%" height="{CAPTION_H}" fill="#1d2026"/>' if barred else ''}
<svg x="{PAD}" y="{PAD}" width="{COLS * CW:.0f}" height="{h - PAD}">
<g class="film">{"".join(uses)}</g>
</svg>
</svg>
'''


# ---- a popup laid over a frame --------------------------------------------

# tmux's popup at -w 90% -h 85%, centred, as aq opens it.
POP_W, POP_H = COLS * 90 // 100, ROWS * 85 // 100
POP_X, POP_Y = (COLS - POP_W) // 2, (ROWS - POP_H) // 2


def grid(line):
    """A row as COLS cells of (char, style); the second half of a wide
    character is None."""
    row = [(" ", (FG, BG, False, False, False, False))] * COLS
    for col, c, w, style in cells(line):
        if col < COLS:
            row[col] = (c, style)
            if w == 2 and col + 1 < COLS:
                row[col + 1] = None
    return row


def put(row, col, cell):
    if row[col] is None and col > 0:
        row[col - 1] = (" ", row[col - 1][1] if row[col - 1] else cell[1])
    if row[col] is not None and row[col][0] and col + 1 < COLS and row[col + 1] is None:
        row[col + 1] = (" ", row[col][1])
    row[col] = cell


def sgr_of(style):
    fg, bg, bold, dim, italic, under = style
    rgb = lambda h: ";".join(str(int(h[i:i + 2], 16)) for i in (1, 3, 5))
    codes = ["0", f"38;2;{rgb(fg)}", f"48;2;{rgb(bg)}"]
    codes += [c for c, on in (("1", bold), ("2", dim), ("3", italic), ("4", under)) if on]
    return f"\x1b[{';'.join(codes)}m"


def serialise(row):
    out, cur = "", None
    for cell in row:
        if cell is None:
            continue
        if cell[1] != cur:
            out += sgr_of(cell[1])
            cur = cell[1]
        out += cell[0]
    return out + "\x1b[0m"


def composite(screen, popup, title):
    """`popup`'s screen in a bordered box over `screen`, as tmux shows it."""
    rows = [grid(l) for l in (screen.split("\n") + [""] * ROWS)[:ROWS]]
    inner = (popup.split("\n") + [""] * POP_H)[:POP_H - 2]
    border = (FG, BG, False, False, False, False)
    top = "┌" + title[:POP_W - 2].ljust(POP_W - 2, "─") + "┐"
    for y in range(POP_H):
        row = rows[POP_Y + y]
        if y in (0, POP_H - 1):
            text = top if y == 0 else "└" + "─" * (POP_W - 2) + "┘"
            for i, c in enumerate(text):
                put(row, POP_X + i, (c, border))
            continue
        put(row, POP_X, ("│", border))
        put(row, POP_X + POP_W - 1, ("│", border))
        cells_in = grid(inner[y - 1])
        for i in range(POP_W - 2):
            cell = cells_in[i]
            if cell is None:
                row[POP_X + 1 + i] = None
            else:
                put(row, POP_X + 1 + i, cell)
    return "\n".join(serialise(r) for r in rows)


# ---- the scenes ------------------------------------------------------------

def api_agent(**kw):
    return {"name": "api", "before": {"limiter.py": LIMITER_OLD, "tests/test_limiter.py": TEST_OLD},
            "after": {"limiter.py": LIMITER_NEW, "tests/test_limiter.py": TEST_NEW},
            "talk": API_TALK, **kw}


def scene_review():
    w = World([api_agent(replies=["Good catch. I'll drop buckets that have been full for an hour, "
                                  "in a sweep every 1,000 calls, and add a test for it."])])
    w.see("○")
    with Recorder(w) as rec:
        w.say("api is changing the rate limiter.", 2)
        w.wait("api", True)
        w.see("limiter.py")
        w.say("It finishes its turn. Its diff comes to you as a card.", 3.5)
        w.keys("v", gap=1.5, does="view the diff")
        w.say("Find a line that needs a change.", 1)
        w.keys(*["j"] * int(os.environ.get("DEMO_J", "13")), gap=0.25, does="move down")
        time.sleep(0.6)
        w.say("Comment on it, as in a pull request.", 1)
        w.keys("c", does="comment")
        w.type("Buckets are never removed, so one per key ever seen stays in memory forever.")
        time.sleep(0.8)
        w.keys("C-s", does="save")
        time.sleep(1.5)
        w.say("Read the next file.", 0.8)
        w.keys("L", does="next file")
        time.sleep(1.5)
        w.say("Send your comments back to api as one message.", 1.5)
        w.keys("s", does="send")
        w.see("Good catch")
        w.say("api reads your comment and gets on with the fix.", 3.5)
    return w, rec


def scene_step():
    edit_old = "        now = time.time()\n"
    w = World([api_agent(after={})], modes={"api": "step"})
    w.see("○")
    repo = w.repos["api"]
    with Recorder(w) as rec:
        w.say("Step mode: each edit waits for your yes.", 2)
        payload = {
            "session_id": SESSION_ID, "transcript_path": str(w.base / "none.jsonl"),
            "cwd": str(repo), "permission_mode": "acceptEdits", "hook_event_name": "PreToolUse",
            "tool_name": "Edit", "tool_use_id": "toolu_demo1",
            "tool_input": {"file_path": str(repo / "limiter.py"),
                           "old_string": "import time\n",
                           "new_string": "import threading\nimport time\n"},
        }
        first = w.hook("pre-tool", payload)
        w.see("threading")
        w.say("api wants to add an import to limiter.py.", 3)
        w.keys("y", does="allow")
        first.wait()
        (repo / "limiter.py").write_text(LIMITER_OLD.replace("import time\n",
                                                             "import threading\nimport time\n"))
        time.sleep(1)
        payload.update(tool_use_id="toolu_demo2", tool_input={
            "file_path": str(repo / "limiter.py"), "old_string": edit_old,
            "new_string": "        now = time.monotonic()\n"})
        second = w.hook("pre-tool", payload)
        w.see("monotonic")
        w.say("The next edit changes how the time is read.", 3)
        w.keys("n", does="reject")
        w.say("Say why, and api tries another way.", 0.5)
        w.type("Keep time.time() for now: the tests freeze it with freezegun.")
        time.sleep(0.6)
        w.keys("Enter", does="send")
        second.wait()
        w.say("The edit is refused, with your reason.", 3)
    return w, rec


def scene_quiz():
    w = World([api_agent()], modes={"api": "quiz"})
    w.see("○")
    with Recorder(w) as rec:
        w.say("Quiz mode: api finishes its turn.", 1)
        w.wait("api", True)
        w.see("Your answer")
        w.say("aq asks you to explain the change in your own words.", 3.5)
        # A first try that is off gets a leading question, not the answer.
        w.type("It sets the key's count back to zero, I think.")
        time.sleep(0.8)
        w.keys("C-s", does="answer")
        w.see("Not yet.")
        w.say("A wrong answer gets a hint, not the answer.", 4)
        w.type("It tops the bucket up for the hour that passed, at rate tokens a second, "
               "but never past burst, so the key gets its full 10 back.")
        time.sleep(0.8)
        w.keys("C-s", does="answer")
        w.see("Question 2 of 3")
        w.say("Right. On to the next question.", 2)
        # The card behind the box shows the verdict on the last answer.
        w.keys("Escape", does="close")
        w.say("The card shows how you did.", 4)
    return w, rec


def scene_sessions():
    w = World([
        dict(name="api", talk=API_TALK, waiting=True,
             replies=["Updated README.md: the Rate limits section now describes the bucket of 10 "
                      "that refills at per_minute, per key."]),
        dict(name="web", talk=WEB_TALK),
        dict(name="docs", talk=DOCS_TALK, waiting=True),
    ])
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Nothing waits for you, so aq shows every session live.", 2.5)
        w.keys("l", gap=1.5, does="next session")
        w.keys("l", gap=1.5, does="next session")
        w.keys("h", "h", gap=1.2, does="back")
        w.say("Write to the session on screen.", 1)
        w.keys("Enter", does="message")
        w.type("update the README's rate limit section to match")
        time.sleep(0.6)
        w.keys("Enter", does="send")
        w.see("Updated README.md")
        w.say("api gets the message and does it.", 2.5)
        w.say("Ask where a session is up to.", 1)
        w.keys("W", does="where is it?")
        w.see("Needs you")
        w.say("A copy of the session answers. api is not asked.", 4)
        w.keys("q", does="close")
        time.sleep(1.5)
    return w, rec


SHELL_TALK = """\033[1m❯ put the new limits live on the server too\033[0m

● The config on the server is updated, but the running service still has
  the old limits. Restarting it needs sudo, which I can't run from here.
  Run this yourself:

  ! sudo systemctl restart api

  Then I'll make a few test calls to check the new limits.
"""


def scene_shell():
    w = World([dict(name="api", talk=SHELL_TALK, waiting=True)], client=True)
    base, repo = w.base, w.repos["api"]
    # The session's transcript, where aq finds the suggested command, and a
    # plain prompt for the shell.
    said = SHELL_TALK.split("● ", 1)[1].replace("\n  ", "\n").strip()
    project = base / ".claude" / "projects" / "-demo-api"
    project.mkdir(parents=True)
    # Compact, as Claude Code writes them.
    (project / f"{SESSION_ID}.jsonl").write_text("\n".join(json.dumps(line, separators=(",", ":")) for line in [
        {"type": "user", "message": {"content": "put the new limits live on the server too"}},
        {"type": "assistant", "message": {"content": [{"type": "text", "text": said}]}},
    ]) + "\n")
    (base / ".zshrc").write_text("PS1='%F{blue}%~%f ❯ '\n")
    w.see("sudo systemctl")
    with Recorder(w) as rec:
        w.say("api needs you to run a command with sudo.", 3)
        w.keys("!", gap=0, does="shell")
        aq_files = base / "run" / "aq-shell"
        w.wait_for("aq's zsh files", lambda: (aq_files / ".zshrc").exists())
        # aq's popup is real but tmux draws it outside any pane, so the same
        # zsh setup runs in a hidden pane of the popup's size, laid over the
        # frames. Its own copy of the files, since the popup uses up `typed`.
        mine = base / "popup-shell"
        mine.mkdir(mode=0o700)
        for name in (".zshenv", ".zshrc"):
            text = (aq_files / name).read_text().replace(str(aq_files), str(mine))
            (mine / name).write_text(text)
        (mine / "typed").write_text("sudo systemctl restart api")
        w.tmux("new-window", "-d", "-t", "demo:", "-n", "popup", "-c", str(repo),
               f"env HOME={base} ZDOTDIR={mine} AQ_ZDOTDIR={base} zsh")
        w.tmux("set-option", "-w", "-t", "demo:popup", "window-size", "manual")
        w.tmux("resize-window", "-t", "demo:popup", "-x", str(POP_W - 2), "-y", str(POP_H - 2))
        pane = w.tmux("display-message", "-p", "-t", "demo:popup", "#{pane_id}").strip()
        w.wait_for("the typed command", lambda: "restart api" in w.tmux("capture-pane", "-p", "-t", pane))
        w.overlay = (pane, " shell in api · exit or Ctrl-D closes it · Claude's last command is "
                           "typed in, Enter runs it ")
        w.say("A shell opens in api's folder, with the command typed in.", 5)
    return w, rec


def scene_tour():
    w = World([dict(name="api", talk=API_TALK, waiting=True)], tour=True)
    w.see("Welcome to aq")
    with Recorder(w) as rec:
        w.say("The first time aq runs, a short tour starts.", 2.5)
        # The pages up to "Try it", then each practice card, key by key.
        for _ in range(4):
            w.keys("Right", gap=2.2, does="next page")
        w.see("try it")
        w.say("Then you try each kind of card on a practice project.", 1.5)
        for k, does in (("j", "down"), ("L", "next file"), ("v", "view"), ("F1", "help"),
                        ("Escape", "close"), ("c", "comment")):
            w.keys(k, gap=1.6, does=does)
        w.type("Should this strip tabs too?")
        time.sleep(0.8)
        for k, does in (("C-s", "save"), ("d", "done"), ("s", "send"), ("a", "approve")):
            w.keys(k, gap=2, does=does)
        w.see("Try it: step mode")
        w.say("Step mode: each edit waits for your yes.", 2.5)
        for k, does in (("M", "mode"), ("y", "allow"), ("n", "reject")):
            w.keys(k, gap=2.2, does=does)
        w.type("Return the greeting, as before")
        w.keys("Enter", gap=1, does="send")
        w.see("Try it: quiz mode")
        w.say("Quiz mode: explain the change in your own words.", 2.5)
        for k, does in (("M", "mode"), ("i", "answer")):
            w.keys(k, gap=2.2, does=does)
        w.type("'Hello, ' with no name: the check lets spaces through")
        w.keys("C-s", gap=3.5, does="answer")
        w.keys("c", gap=1, does="close")
        w.see("Modes, in short")
        w.say("Last, the sessions view.", 2.5)
        w.keys("Right", gap=3, does="next page")
        w.keys("Right", "l", gap=2, does="next")
        w.keys("Enter", gap=2, does="message")
        w.type("Do the chart colours as well")
        w.keys("Enter", gap=2, does="send")
        w.keys("W", gap=3.5, does="where is it?")
        w.keys("Escape", gap=1.8, does="close")
        w.keys("g", gap=1.8, does="go to window")
        w.keys("N", gap=1.8, does="new session")
        w.keys("Tab", gap=1.8)
        w.type("Fix the flaky login test")
        w.keys("Enter", gap=2.2, does="start")
        w.keys("M", gap=2.2, does="mode")
        w.keys("M", gap=1, does="mode")
        w.see("That's it")
        w.say("That's the tour. F1 shows every key at any time.", 3)
    return w, rec


QUESTION_TALK = """\033[1m❯ open a PR for the limiter change\033[0m

● Here is the draft.

  Title: Rate limit per key with a token bucket

  - Each API key gets its own bucket of 10 calls.
  - The bucket refills at per_minute, so short bursts are allowed.

  Approve and I'll push the branch and open the PR.
"""


def write_transcript(w, name, asked, said):
    """The session's transcript, where aq reads its last message."""
    project = w.base / ".claude" / "projects" / f"-demo-{name}"
    project.mkdir(parents=True, exist_ok=True)
    (project / f"{SESSION_ID}.jsonl").write_text("\n".join(
        json.dumps(line, separators=(",", ":")) for line in [
            {"type": "user", "message": {"content": asked}},
            {"type": "assistant", "message": {"content": [{"type": "text", "text": said}]}},
        ]) + "\n")


def scene_questions():
    w = World([dict(name="api", talk=QUESTION_TALK, waiting=False)], modes={"api": "vibe"})
    said = QUESTION_TALK.split("● ", 1)[1].replace("\n  ", "\n").strip()
    write_transcript(w, "api", "open a PR for the limiter change", said)
    w.see("○")
    with Recorder(w) as rec:
        w.say("api is writing a pull request.", 1.5)
        # The turn ends on a request to approve: its message becomes a card.
        w.wait("api", True)
        w.see("Claude is asking")
        w.say("Its turn ends on a question, so the question comes as a card.", 4.5)
        w.keys("a", gap=2.5, does="approve")
        w.wait("api", False)
        w.say("api opens the PR, then asks what to do next.", 1)
        # Claude's own option menu, caught by the hook before it shows.
        hook = w.hook("pre-tool", {
            "session_id": SESSION_ID, "transcript_path": "", "cwd": str(w.repos["api"]),
            "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_use_id": "t1",
            "tool_input": {"questions": [
                {"question": "The PR is open. What should I do while it is reviewed?",
                 "header": "Next", "multiSelect": False, "options": [
                     {"label": "Update the README",
                      "description": "It still describes the old 60-calls-a-minute window"},
                     {"label": "Add a burst test",
                      "description": "Nothing checks that an 11th quick call is refused"},
                     {"label": "Nothing", "description": "Wait for the review"}]}]}})
        w.see("What should I do")
        w.say("Claude Code's own menu of options comes as a card too.", 4)
        w.keys("j", gap=1.2, does="down")
        w.keys("Enter", gap=1, does="pick")
        hook.wait(timeout=10)
        w.say("Your pick goes back to api.", 3)
    return w, rec


ITEMS_TALK = """\033[1m❯ finish the limiter and get it ready for review\033[0m

● The limiter is done and its tests pass. Three things need you before I go
  on.

  1. Should I open the PR now, or add a burst test first?
  2. What should the PR's title say?
  3. Please run gh auth refresh -s project, so I can put the PR on the
     board.
"""


def scene_items():
    w = World([dict(name="api", talk=ITEMS_TALK, waiting=False)])
    said = ITEMS_TALK.split("● ", 1)[1].replace("\n  ", "\n").strip()
    write_transcript(w, "api", "finish the limiter and get it ready for review", said)
    w.see("○")
    with Recorder(w) as rec:
        w.say("api finishes the limiter, and its reply asks three things.", 1.5)
        # The turn ends on three things for you: Haiku lists them, and each
        # becomes a card of its own.
        w.wait("api", True)
        w.see("Decision 1 of 3", timeout=30)
        w.say("Each one becomes a card. The first is a choice.", 3.5)
        w.keys("j", gap=1.2, does="down")
        w.keys("Enter", gap=1.5, does="pick")
        w.say("The second needs your own words.", 1.5)
        # A question with no options: only your own words answer it.
        w.keys("Enter", gap=1.2, does="reply")
        w.type("Rate limit per key with a token bucket")
        time.sleep(0.8)
        w.keys("Enter", gap=1.5, does="send")
        w.say("The third is a task for you. Do it, then say so.", 2.5)
        # Done: the last answer sends all three as one message.
        w.keys("y", gap=1.5, does="done")
        w.say("All three answers go back to api as one message.", 3)
    return w, rec


WEB_WORKING = """\033[1m❯ the signup form loses its state on a validation error\033[0m

● Reading src/signup/Form.tsx…

● The form keeps its state now. The fix needs the new column from the
  last migration, so I'll run it against the dev database.
"""

DOCS_WORKING = """\033[1m❯ add a page on the new export format\033[0m

● Reading src/export/format.ts…
"""


PLAN = """## Rate limit per key

The limiter shares one 60-calls-a-minute window between every caller, so one
busy key can lock out the rest.

1. Replace the window in limiter.py with a token bucket per key: 10 tokens,
   refilled at per_minute.
2. Keep the per_minute argument, so callers do not change.
3. Rewrite tests/test_limiter.py: a burst of 10 passes, the 11th is refused,
   and one key's burst leaves another key alone.
4. Run the tests."""

PLAN_TALK = """\033[1m❯ the API's rate limit is one shared window; plan a token bucket per key\033[0m

● Reading limiter.py and tests/test_limiter.py…

● Updated plan
  ⎿  /plan to preview
"""

PLAN_MENU = """ Ready to code?
 Here is Claude's plan:
""" + "".join(f"   {line}\n" for line in PLAN.splitlines()) + """
 Claude has written up a plan and is ready to execute. Would you like to proceed?
 ❯ 1. Yes, and use auto mode
   2. Yes, manually approve edits
   3. Tell Claude what to change
"""


def scene_plan():
    w = World([dict(name="api", talk=PLAN_TALK, waiting=False,
                    replies=["Auto mode on. Replacing the window in limiter.py with a token "
                             "bucket per key…"])])
    talk = w.base / "api.talk"
    w.see("○")
    with Recorder(w) as rec:
        w.say("api has planned the change and asks to start.", 1.5)
        # Claude Code asks aq through its hook, and draws its own menu too.
        approval = w.hook("permission", {
            "session_id": SESSION_ID, "transcript_path": "", "cwd": str(w.repos["api"]),
            "hook_event_name": "PermissionRequest", "tool_name": "ExitPlanMode",
            "tool_input": {"plan": PLAN}, "permission_suggestions": []})
        Path(f"{talk}.menu").write_text(PLAN_MENU)
        os.kill(int(Path(f"{talk}.pid").read_text()), signal.SIGUSR1)
        w.see("Key points:")
        w.say("Claude Haiku sums up the plan in a few key points.", 5)
        # y approves the plan and picks yes in Claude Code's menu.
        w.keys("y", does="approve")
        approval.wait(timeout=10)
        w.see("Auto mode on")
        w.say("y also picks yes in Claude Code's own menu. api starts.", 4)
    return w, rec


def scene_zen():
    w = World([
        dict(name="api", talk=API_TALK, waiting=True),
        dict(name="web", talk=WEB_TALK),
        dict(name="docs", talk=DOCS_TALK, waiting=True),
    ])
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Hide everything but the sessions themselves.", 2.5)
        w.keys("z", gap=3, does="zen")
        w.keys("l", gap=2.5, does="next session")
        w.keys("l", gap=2.5, does="next session")
        w.keys("z", gap=2.5, does="back")
    return w, rec


def scene_hero():
    """The README's first video: what aq is for, start to end, captioned."""
    w = World([
        api_agent(replies=["Good catch. I'll drop buckets that have been full for an hour, "
                           "in a sweep every 1,000 calls, and add a test for it."]),
        dict(name="web", talk=WEB_WORKING),
        dict(name="docs", talk=DOCS_WORKING),
    ], codex=True)
    session = {name: SESSION_ID if i == 0 else f"{SESSION_ID[:-1]}{i}"
               for i, name in enumerate(["api", "web", "docs"])}
    write_transcript(w, "api", "the API's rate limit is one shared window; "
                     "make it a token bucket per key", "Done: a token bucket per key.")
    w.see("○")
    with Recorder(w) as rec:
        w.say("Three agents work in tmux. aq runs beside them.", 3)
        w.keys("l", gap=1.4, does="next session")
        w.keys("l", gap=1.4, does="next session")
        w.keys("l", gap=1.4, does="next session")
        permission = w.hook("permission", {
            "session_id": session["web"], "transcript_path": "", "cwd": str(w.repos["web"]),
            "hook_event_name": "PermissionRequest", "tool_name": "Bash",
            "tool_input": {"command": "npm run db:migrate -- --env dev",
                           "description": "Apply the pending migration to the dev database"},
            "permission_suggestions": []})
        w.see("Apply the pending migration")
        w.say("1. web asks to run a command. It comes to you as a card.", 4)
        # The api session finishes while the card is up: its review waits behind it.
        w.wait("api", True)
        w.say("api finishes meanwhile. Its card waits its turn: see the top bar.", 4)
        w.say("One key answers the card.", 1.2)
        w.keys("y", does="allow")
        permission.wait(timeout=10)
        w.see("limiter.py")
        w.say("2. The next card: api's finished turn, as a diff.", 3.5)
        w.keys("v", gap=1, does="view the diff")
        w.keys(*["j"] * 13, gap=0.2, does="move down")
        w.say("Comment on a line, as in a pull request.", 1)
        w.keys("c", does="comment")
        w.type("Buckets are never removed, so one per key ever seen stays in memory forever.",
               delay=0.025)
        time.sleep(0.6)
        w.keys("C-s", does="save")
        w.say("Send the comment back to api.", 1.5)
        w.keys("s", does="send")
        time.sleep(2)
        w.wait("api", False)
        question = w.hook("pre-tool", {
            "session_id": session["docs"], "transcript_path": "", "cwd": str(w.repos["docs"]),
            "hook_event_name": "PreToolUse", "tool_name": "AskUserQuestion", "tool_use_id": "t1",
            "tool_input": {"questions": [
                {"question": "Where should the export page go?",
                 "header": "Page", "multiSelect": False, "options": [
                     {"label": "Under Guides", "description": "Next to the import page"},
                     {"label": "Under Reference", "description": "With the file format specs"},
                     {"label": "Its own section", "description": "Linked from the front page"}]}]}})
        w.see("Where should the export page go")
        w.say("3. docs asks a question. Pick an answer by its number.", 4)
        w.keys("2", does="option 2")
        question.wait(timeout=10)
        w.say("Nothing waits now, so aq shows the sessions.", 3.5)
        w.say("Ask where api is up to, without asking api.", 1.2)
        w.keys("W", does="where is it?")
        w.see("Needs you")
        time.sleep(4.5)
        w.keys("q", gap=1, does="close")
        w.say("Hand api's work to another agent.", 1.2)
        w.keys("F", does="hand over")
        w.see("Codex")
        time.sleep(2.5)
        w.keys("x", does="Codex")
        w.see("Opened api-codex")
        w.say("Codex takes over in a git worktree of its own.", 3.5)
        w.say("Claude Code, Codex and Antigravity: one queue for all.", 3.5)
    return w, rec


def scene_new():
    w = World([
        dict(name="api", talk=API_TALK, waiting=True),
        dict(name="web", talk=WEB_TALK),
    ])
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Start a new session in this project, in its own worktree.", 2)
        # In this project, in a worktree of its own.
        w.keys("N", gap=1.5, does="new session")
        w.type("Add a test that an 11th quick call is refused")
        time.sleep(0.8)
        w.say("Pick the agent: Codex, Antigravity or Claude Code.", 0.8)
        # Ctrl-T picks the agent: Codex, Antigravity, then back to Claude Code.
        w.keys("C-t", gap=1.2, does="agent")
        w.keys("C-t", gap=1.2, does="agent")
        w.keys("C-t", gap=1.2, does="agent")
        w.keys("Tab", gap=1.8)
        w.keys("Enter", gap=2.5, does="start")
        w.say("Or start one in another folder, even a new one.", 1.2)
        # In another folder, one that is not there yet.
        w.keys("N", gap=1.2, does="new session")
        w.keys("C-o", gap=2.5, does="other folder")
        w.keys("Down", gap=0.8)
        w.keys("Down", gap=1.2)
        w.type("cli")
        time.sleep(2.5)
        w.keys("Enter", gap=1.8, does="use it")
        w.type("Start a small CLI client for the API")
        time.sleep(0.8)
        w.keys("Enter", gap=3, does="start")
    return w, rec


def scene_settings():
    w = World([dict(name="api", talk=API_TALK, waiting=True)])
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Every setting is one screen away.", 2)
        w.keys("F4", gap=2.5, does="settings")
        w.say("A setting changes as you pick it, such as the theme.", 0.5)
        # The theme changes as it is chosen.
        w.keys("l", gap=1.5, does="next")
        w.keys("l", gap=1.5, does="next")
        w.keys("h", "h", gap=1.2, does="back")
        for _ in range(8):
            w.keys("j", gap=0.5, does="down")
        w.see("Merge PRs by")
        w.say("Or how aq merges pull requests.", 1.2)
        w.keys("l", gap=1.5, does="next")
        w.keys("h", gap=2, does="back")
        w.keys("Escape", gap=2, does="close")
    return w, rec


def scene_merge():
    # The session works on the PR's branch, so aq reviews the PR in its folder.
    w = World([api_agent(after={}, talk=MERGE_TALK)], gh=True)
    repo, origin = w.repos["api"], w.base / "origin.git"
    run("git", "init", "-q", "--bare", "-b", "main", str(origin))
    git(repo, "remote", "add", "origin", str(origin))
    git(repo, "push", "-q", "origin", "main")
    git(repo, "checkout", "-q", "-b", "rate-limit-per-key")
    (repo / "limiter.py").write_text(LIMITER_NEW)
    (repo / "tests" / "test_limiter.py").write_text(TEST_NEW)
    git(repo, "commit", "-qam", "Rate limit per key with a token bucket")
    w.see("○")
    with Recorder(w) as rec:
        w.say("api has opened pull request #12.", 2)
        w.keys("R", does="pull requests")
        w.see("#12")
        w.say("aq lists the open pull requests.", 2)
        w.keys("Enter", does="open")
        w.see("limiter.py")
        w.say("The PR opens as a review card, like a finished turn.", 3.5)
        w.keys("a", does="approve")
        w.see("Ready to merge")
        w.say("Approved with no comments, so aq offers to merge it.", 3.5)
        w.keys("y", does="merge")
        w.see("Merged PR #12")
        w.say("Merged. Merges always wait for your yes.", 3.5)
    return w, rec


def scene_fork():
    """T and W ask a fork of the session, so its own conversation is left as it was."""
    w = World([
        dict(name="api", talk=API_TALK, waiting=True),
        dict(name="web", talk=WEB_TALK),
    ])
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Catch up on a session without reading its whole turn.", 2)
        w.keys("T", does="sum up")
        w.see("Decide whether a burst")
        w.say("A copy of the session sums up its last turn.", 5)
        w.keys("q", gap=1.5, does="close")
        w.keys("W", does="where is it?")
        w.see("Needs you")
        w.say("api itself is not asked, so its context stays clean.", 5)
        w.keys("q", gap=2, does="close")
    return w, rec


def scene_handoff():
    """F hands a Claude Code session over to Codex, with its latest turns."""
    w = World([dict(name="api", talk=API_TALK, waiting=True)], client=True, codex=True)
    said = API_TALK.split("● ", 1)[1].replace("\n  ", "\n").strip()
    write_transcript(w, "api", "the API's rate limit is one shared window; "
                     "make it a token bucket per key", said)
    w.see("each key now gets")
    with Recorder(w) as rec:
        w.say("Hand api's work to another agent.", 2)
        w.keys("F", does="hand over")
        w.see("Codex")
        w.say("Pick the agent. It gets api's latest turns.", 3)
        w.keys("x", does="Codex")
        # aq stays on screen; the status line names Codex's new window.
        w.see("Opened api-codex")
        w.say("Codex starts in a new window and git worktree. api runs on.", 5)
    return w, rec


MERGE_TALK = """\033[1m❯ open a PR for the limiter change\033[0m

● Pushed rate-limit-per-key and opened PR #12: Rate limit per key with a
  token bucket. The tests pass.
"""


SCENES = {"hero": scene_hero, "settings": scene_settings, "merge": scene_merge,
          "fork": scene_fork, "handoff": scene_handoff, "review": scene_review, "questions": scene_questions, "items": scene_items, "new": scene_new, "step": scene_step, "quiz": scene_quiz, "shell": scene_shell,
          "tour": scene_tour, "plan": scene_plan, "zen": scene_zen,
          "sessions": scene_sessions}


def main():
    names = sys.argv[1:] or list(SCENES)
    run("cargo", "build", "-q", cwd=ROOT)
    OUT.mkdir(parents=True, exist_ok=True)
    for name in names:
        try:
            w, rec = SCENES[name]()
            # Captions need time to be read, so pauses are cut at 6 s only.
            svg = to_svg(rec.frames, rec.end, max_idle=6)
        finally:
            for w in list(WORLDS):
                w.close()
        (OUT / f"{name}.svg").write_text(svg)
        if dump := os.environ.get("DEMO_DUMP"):
            plain = [run("sed", "s/\x1b\\[[0-9;]*m//g", inp=f) for _, f, *_ in rec.frames]
            Path(dump, f"{name}.txt").write_text("\n=====\n".join(plain))
        print(f"{name}: {len(rec.frames)} frames, {len(svg) // 1024} KB")


if __name__ == "__main__":
    main()
