use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::theme::Theme;

/// The help page F1 opens. Lines starting with `# ` are headings.
pub const TEXT: &str = "\
# What aq does
aq collects what your Claude sessions in tmux need from you and shows it
one card at a time. The top bar counts what is waiting behind the card.
Codex, Antigravity and pi sessions join the queue once their hooks are
set up (the docs' page on other agents); /btw, m, P and C stay Claude
Code's own.

# Modes
Each project (git checkout) has one mode, shown on its tab when it is not
review. M on a card from that project, or on its tab when nothing waits,
moves it to the next mode. A new mode applies from the session's next
finished turn; the card on screen stays as it is.
  review board   when a session finishes, review its whole diff and
                 send line comments back as one message
  step by step   each edit waits for you before it is applied; needs
                 the aq hooks, so restart sessions started before them
  vibe           nothing is checked: no cards when a session finishes
  quiz           when a session finishes, explain pieces of its diff in
                 your own words: what the code does, or why it was done
                 that way; one question on the whole change comes last.
                 A gap the judge finds becomes keep-as-is or send-a-fix
  peer           when a session finishes, an agent from another provider
                 (Codex for Claude, Claude for the rest) reviews its diff
                 and its comments go straight back to the session; you get
                 a card once it approves, or after two rounds of comments
                 (F4 changes the reviewer and the rounds). :check and a
                 command, such as :check cargo test, runs that first: a
                 failure goes back to the session, not to the reviewer

# Every card
  b    /btw: ask the session a side question; only the answer shows,
       and the session's conversation is not added to (b on a step
       card moves back a word)            Space  skip this card
                                          B      move it to the back of the queue
  W    where are we: a short summary of what is done and what is left
  T    TL;DR: Haiku sums up the latest turn, what matters most first
  F    hand the session over to another agent: c Claude Code, x Codex,
       a Antigravity, p pi; it opens in a new window and this one keeps
       going
  N    a new session in this project, in a tmux window of its own
       (with none open, in aq's folder); what you type is its first
       prompt. Ctrl-T in the box picks the agent (Claude Code, Codex,
       Antigravity, pi), and Tab gives it a git worktree of its own
       (--worktree; Claude Code and Codex only). Ctrl-O there picks
       another folder: type a path (Tab completes, arrows choose a
       match), and one that is not there yet is made when the session
       starts. If Claude asks whether to trust the folder, aq asks you:
       y trusts it, n closes it, and a trusts every folder waiting
  O    open a workspace: the git repos in a folder, each in a Claude
       session of its own, as windows here sharing a row of tabs.
       Pick the folder, untick repos you don't want, Enter opens the rest;
       aq saves the set, and O lists it next time. Repos open already in
       that workspace are left as they are
  !    this project's shell in a popup; for sudo, logins, or commands
       Claude may not run. The command Claude last suggested (a
       `! command`, a shell code block or a `sudo` command) is copied and
       typed in ready to run. Ctrl-Q hides the shell and it keeps
       running, so sudo does not ask again each time; exit ends it
  E    a quick Claude session in a popup, for a small job such as an
       email, in a folder of its own (~/.local/share/aq/quick), with no
       tab or cards. Ctrl-Q ends it; the folder goes if it is empty, and
       if it left files aq says where they are
  R    review a pull request              M    next mode for this project
  Ctrl-Q close any window or popup (Esc too)
  F1   this help                          Q    quit aq
  F2   the tour again                     F3   show or hide the keys row
  F4   settings: h/l chooses, and it is saved at once
  :    a command by name: check, help, login, model, new, open, quit,
       restart, settings, tour or update. The first letter is enough (:q
       quits); Tab completes it. :update runs each agent's own updater,
       then restarts the sessions left on an old version

# Moving around, vim style
  j/k        line                 Ctrl-d/Ctrl-u  half a page
  gg/G       first/last line      Ctrl-f/Ctrl-b  whole page
  {/} or [c/]c   previous/next change
  H/L or [[/]]   previous/next file; tab also goes to the next one
                 (on a step card, H/L and tab move between changes)

# Review card
  c  comment     x  delete comment   s  send comments   a  approve all
  d  mark the file done: it is ticked and skipped   u  show done files again
  j/k line   V range   ]c/[c change   H/L or tab file
  v  split or unified view           r  whole branch or this round
  m  Markdown as written, or as read (the default)
  f  hide or show the file list (remembered); hidden, a mark per file
     stays: ✓ done, ● on screen, ○ left
  e  open the file at this line in $VISUAL or $EDITOR, in a popup
  w  what this code does: Haiku sums up the line, or the V range, and
     says what each function it uses does

# PR review
R opens a pull request as a review card: the list of open PRs, a number
or a pasted link. aq never switches a branch in a session's folder. Your
own PR is reviewed in the folder that has its branch, else in a worktree
aq makes. Someone else's (a teammate's too) is checked out on its head
commit, with no branch.
  c  comment as on any review card   i  read the PR description
  W  ask where the PR stands, with its description
  D  close the PR review (removes a worktree aq made, if it is clean
     and no session runs in it)
Your PR:  s  send the comments to the session in that folder, which fixes
  and pushes; with none there, a new session starts with them
  a  approve: the PR review ends, and a worktree goes as with D. With
     no comments aq asks whether to merge: y merges (rebase unless F4
     says otherwise), n only approves
Someone else's PR:
  r  check it out again, for new commits
  s  comment   a  approve   X  request changes
  Each opens a summary box: Enter posts one review to GitHub, Esc cancels.
  An approval with no comments then asks whether to merge, as above.
  A comment GitHub cannot take on a line goes in the review's main text
  with its path and lines, tagged file (GitHub's diff has the file, not
  the lines) or top (it has not the file). If GitHub's diff could not be
  read, every comment goes there.
  Posting is refused if the PR moved on GitHub: press r, then check
  where your comments sit. After a post that may have reached GitHub,
  aq checks GitHub before it posts again.

# Step card
  y  allow   n  reject with a reason   e  ask for a different change
  j/k move   H/L or tab change   za fold   zR unfold all
  w/b word   gd find the word in the project   m raw input

# Shell change card
  y  keep the change   u  ask Claude to undo it
  j/k line   ]c/[c change   H/L or tab file   v view   f file list

# Permission card
A summary is on top and the request is hidden under it.
  y  allow, on the summary alone (on a plan, y also picks Yes, and
     use auto mode in Claude's plan menu)   n  deny with a reason
  v  show the whole request, or hide it again
  With no summary to go on, y needs you to have scrolled to the end.
  j/k scroll   PgUp/PgDn page   G end   g  go to the agent's window
  c  copy every link and code on the card, and list them to choose from

# Flagged action card
A risky action Claude runs (a push, a merge, a PR comment, a release) is
held in every mode on a permission card with a band: ▌▌ SOMEONE ELSE or
AS YOU, or ▲ MAIN BRANCH, TAG, RELEASE, FORCE PUSH, DELETE BRANCH...
  y  allow, on the summary in the band   n  deny with a reason
  v  show the whole request, or hide it again
  j/k scroll   PgUp/PgDn page   G end   g  go to the agent's window
  c  copy every link and code on the card, and list them to choose from
A card whose band reads aq could not check this is held too.
A push or merge to main, a comment as you, or a call aq cannot place,
in your own repo, is not held when your latest prompt to the session
approved it (Approved, carry on., go ahead, yes, saved replies 1-3).
A repo you can push to counts as your own.
An unanswered call is refused, never allowed. The log is flags.jsonl
in aq's state folder.

# Question card
When a session ends its turn by asking you something (to approve a
draft, to choose between two ways), its message becomes a card. A turn
that asks nothing becomes a Your move card with the same keys, except
in vibe mode.
  A reply that leaves you two or more things to decide, answer or do
  shows each as a card of its own (Haiku lists them): j/k choose (an
  option, yes/no, done/not yet, or your own words), Enter picks, o own
  words, h/l the item before or next, v whole reply. ? asks about the
  item: Haiku answers in the card and the session never sees it; an
  answer in your own words that ends in ? is asked the same way. A asks
  the session's own model instead. The answer to the
  last item sends them all as one message; l past it lists them first.
  Each has a coloured tag: DECISION (your call), QUESTION (only you
  know) or TO DO (an action you do yourself, then say Done).
  a  approve (sends: Approved, carry on.)   Enter  reply in your own words;
     Claude's suggestion shows in lighter text, Tab or Ctrl-F fills it in
     a is there only when it asks for a go-ahead or names its pick
  1-9  send that saved reply (replies in config.toml; the key row
       shows them)
  d  done for now: closes the card and sends nothing
  x  stash the card      g  go to the session's window   j/k scroll
  c  copy every link and code on the card (web links, #123 as its
     GitHub link, one-time codes, commands, shell code blocks), as on
     message, permission, choice and menu cards. With more than one, a
     list opens, all ticked: Space ticks or unticks and copies what is
     ticked, a ticks all or none, Enter copies only the row it is on,
     ! types that row in the project's shell (not run until Enter)
  S  the stashed questions: Enter brings one back, x drops it
  r  read it fast, a word at a time: Space pauses, ↑/↓ or a typed
     number and Enter set the words a minute, ←/→ go back or on

When Claude asks with its own menu of options, the card lists them:
  1-9  pick   j/k + Enter  the same
  where several apply: Space or 1-9 ticks, Enter answers
  o  answer in your own words   u  back a question
  x  let the menu show in the session's window instead   g  and go there
This needs AskUserQuestion in the PreToolUse hook's matcher.
A question or menu that leads to a flagged action shows the same band.
Answering never approves the action: each one is held on its own card.

# Login card
A session says it is logged out. Any agent can: Claude Code, Codex,
Antigravity or pi. :login logs in without a card.
  Enter  run the agent's own login in a window over aq; then every
         session of it that asked restarts and carries on
  F      hand the work to another agent instead
  g      go to the session's window   x  log in there yourself

# Message card
A session ran aq tell to ask another session to do something. Nothing
reaches the other session until you say so (in vibe mode, it goes at once).
  y  send it, starting 'From the <name> session:'   e  edit it first
  n  drop it   j/k scroll

# Quiz card
Each question opens with its piece of the diff and a box for your answer.
  Ctrl-S or Enter on an empty line  submit    Esc  put the box away
  Enter  answer again after Esc      m  show the whole file
  y  fine as is   c  ask for a fix
An answer that is not right gets a leading question and another try,
twice at most, before the answer is shown.   e  show the answer now
  r  judge or generate again   x  dismiss a failed quiz

# Nothing waiting
A tab per session along the top (● waiting, ○ working); the picked
one's screen fills the rest. After you send or approve a review, that
session is the one picked.
  h/l    pick a session (j/k too)   g  go to its window
  Tab    the session you last typed in, here or in its window, and Tab
         again back to the one before; moving with h/l does not count
  Enter  message it: sent now, or once it is idle (Esc cancels); what
         Claude suggests next shows in lighter text, and Tab or Ctrl-F
         fills it in
  a      approve: sends Approved, carry on. now, or once it is idle
  1-9    send that saved reply, as on a question card
  A      message every session in its row, each once idle
  z      zen mode: no tabs, the session in the cards' column; h/l
         still switch, z again shows the tabs
  r      read its last reply fast, as r on a question card
  b      /btw: type a side question; aq asks it with Claude Code's
         /btw in the session and shows only the answer
  c      copy every link and code in its last reply, and list them
         to choose from; ! in the list types one in the project's shell
  C      /mcp: the session's own window in a popup over aq, with /mcp
         typed in; Enter opens its MCP
         servers to connect, reconnect or turn off; Ctrl-Q closes it
  p      ask an idle session to open a PR (/create-pr) and go there
  m      switch an idle session's model: f fable, o opus, s sonnet, h haiku
         (/model, which also makes it the default for new sessions)
  F      hand it over to another agent: c Claude Code, x Codex,
         a Antigravity, p pi, in a new window; this session keeps going
  P      switch its permission mode: a auto, m manual, e accept edits,
         p plan (presses Shift+Tab in the session until it shows)
  W      where it is up to: Haiku answers from its last two turns, so
         the session itself never sees the question
  T      Haiku sums up its latest turn, in the same box as W
  x      close the session's pane, after a yes (claude --resume reopens it)
  X      restart it in its pane, on the same conversation, to pick up new
         settings, hooks or version; a busy session restarts after its turn
  Esc Esc  stop what it is doing, as Esc in Claude Code; also drops a
         message queued for it
  s      push the message queued for a busy session into its box now;
         Claude Code reads it at its next step
  I      stop what it is doing and send the queued message once it is idle
  M      next mode for its project; the only way back from vibe mode
  Ctrl-U/Ctrl-D, PgUp/PgDn or the wheel   scroll its screen back
  Home   its oldest line     G or End   back to the latest

# Typing in a box
  Ctrl-U  delete to the line start     Ctrl-K  delete to the line end
  Ctrl-W  delete the word before       Alt-Backspace  same, up to punctuation
  Ctrl-A/Ctrl-E  line start/end        Alt-B/Alt-F  word back/forward
  Ctrl-P/Ctrl-N  text from boxes closed before, sent or not: older/newer

# Good to know
A card that takes the screen by itself ignores deciding keys for 1.5 s.
Messages wait until their session is idle at its prompt.
Going to a window leaves aq running; come back with your tmux keys.
Started with no session open, as after a restart, aq reopens the ones
open when it last looked, each with claude --resume in its old window.
A system message (wall, shutdown) written over aq is gone within 5 s;
Ctrl-L clears it now.
tmux's status line is hidden while aq's window shows; it comes back
on other windows and when aq quits.";

/// The help page in a tall window over `area`, scrolled down by `scroll` lines.
pub fn render(frame: &mut Frame, area: Rect, scroll: u16, t: &Theme) {
    let lines: Vec<Line> = TEXT
        .lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(h) => Line::from(Span::styled(
                h.to_string(),
                Style::new().fg(t.acc).add_modifier(Modifier::BOLD),
            )),
            None => Line::styled(l.to_string(), Style::new().fg(t.fg)),
        })
        .collect();
    let panel = super::window::place(area, super::window::Height::Tall);
    let inner = super::window::draw(frame, panel, "Help", &[("j/k", "scroll")], t);
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        inner,
    );
}
