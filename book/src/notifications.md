# Desktop notifications

When a card waits and you are not at aq, aq shows it in your desktop's notification tray, with a summary and buttons to answer it.

This needs a Linux desktop. macOS is not supported yet, though an aq on a Mac can notify a Linux desktop.

## aq on your desktop

There is nothing to set up. aq shows notifications itself when it starts in a desktop session.

## aq on another computer

Install aq on your desktop too, then run this there, with the host as you give it to `ssh`:

```sh
aq notify myserver
```

It reaches the server's aq over ssh, and shows and answers its cards until you press `Ctrl-C`. If the link breaks, as after a sleep, it connects again. If aq is not running on the server, it waits for it. Add the command to your desktop's startup applications to have it always on; ssh must then log in without asking for a password.

The cards go only through that ssh connection. No other service sees them, and no port is opened.

## What you can answer

| Card | Buttons |
|---|---|
| Permission, flagged action | `Allow`, `Deny` |
| Option menu, decision | its options, or a reply |
| Question | `Approve` when it asks for a go-ahead, or a reply |
| Claude Code's own menu | its options |
| Message between sessions | `Send`, `Drop` |
| Review, step, shell change, quiz, login | none: these are answered in aq |

A permission is notified once Haiku has summed it up, and shows that summary; the request itself is in aq. Without a summary it shows the start of the request, and there is no `Allow`, as in aq, where you must then read the whole request first.

A desktop shows three buttons at most, so a card with more options lists them by number. Reply with the number, or in your own words. If the list is too long to show whole, the notification leaves it out and takes no number: open aq to choose. Claude Code's own menus take no reply, so one with more than three options is answered in aq.

KDE Plasma takes a reply in the notification itself. On other desktops `Reply…` opens a small window, which needs `zenity`; without it there is no reply button.

An answer counts only while the card still says what the notification said. If it was answered elsewhere or has changed, a notification says so and nothing is sent.

## When you are at aq

A card you have in front of you in aq gets no notification. aq knows that its window has the focus from the terminal; inside tmux this needs `set -g focus-events on` in `~/.tmux.conf`. Without it, you count as at aq for 30 seconds after your last key.

A notification closes when its card is answered, or once you have the card in front of you in aq.

## Turning them off

`F4`, then `Desktop notifications`. It applies at once, to `aq notify` on other computers too.
