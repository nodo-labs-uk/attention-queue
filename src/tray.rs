//! Shows aq's notices in the desktop's notification tray and hands back what
//! you answer on them. `aq notify <host>` does it for an aq on another
//! computer over ssh; aq does it for itself on a desktop. Either way the
//! notices come from `aq notify --pipe`, run where aq is: one JSON
//! `HookReply` a line on stdout, one JSON `HookRequest` a line on stdin.

use std::io::{BufRead, Write};
use std::time::Duration;

use anyhow::Result;

use crate::ipc::{HookReply, HookRequest};

/// How often `--pipe` looks for an aq that is not running.
const LOOK: Duration = Duration::from_secs(2);

/// Writes `reply` as a line; the reader gone, there is nothing left to do.
fn say(reply: &HookReply) {
    let Ok(line) = serde_json::to_string(reply) else {
        return;
    };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
        std::process::exit(0);
    }
}

/// `aq notify --pipe`: this computer's notices to stdout and the answers
/// from stdin, until stdin closes. Waits for aq when it is not running.
pub fn pipe() -> ! {
    let socket = crate::config::paths().socket;
    // Says the link is up, before there is any notice.
    say(&HookReply::NoDecision);
    let answers = socket.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(req @ HookRequest::Answer { .. }) = serde_json::from_str(&line) {
                let (ok, text) = crate::hook::tell(&answers, &req);
                say(&HookReply::Note { ok, text });
            }
        }
        std::process::exit(0);
    });
    let mut have = Vec::new();
    loop {
        match crate::hook::notices(&socket, have.clone()) {
            Some(list) => {
                have = list.iter().map(|n| n.id.clone()).collect();
                say(&HookReply::Notices { list });
            }
            None => {
                // aq stopped, and its cards with it.
                if !have.is_empty() {
                    have.clear();
                    say(&HookReply::Notices { list: Vec::new() });
                }
                std::thread::sleep(LOOK);
            }
        }
    }
}

/// Whether aq runs on a desktop it can show notifications on itself.
pub fn on_desktop() -> bool {
    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    // A `DISPLAY` with a host in it is another computer's, through ssh.
    cfg!(target_os = "linux")
        && (set("WAYLAND_DISPLAY").is_some() || set("DISPLAY").is_some_and(|d| d.starts_with(':')))
}

#[cfg(not(target_os = "linux"))]
pub async fn run(_: Option<String>, _: bool, _: impl Future<Output = ()>) -> Result<()> {
    anyhow::bail!("aq notify shows notifications on a Linux desktop only, so far")
}

#[cfg(target_os = "linux")]
pub use linux::run;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::process::Stdio;
    use std::time::Duration;

    use anyhow::{Context, Result, bail};
    use futures_util::StreamExt;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::process::{Child, ChildStdin, Command};
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
    use zbus::Variant;

    use crate::ipc::{HookReply, HookRequest};
    use crate::notify::{Answer, MAX_BUTTONS, Notice};

    /// How long to wait before starting a link that broke again.
    const RETRY: Duration = Duration::from_secs(5);
    /// What ssh exits with when the connection itself failed.
    const SSH_FAILED: i32 = 255;
    /// Finds aq where its installer and cargo put it: a command over ssh
    /// runs without your shell's own `PATH`.
    const REMOTE: &str =
        r#"sh -c 'PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH" exec aq notify --pipe'"#;
    /// The action KDE shows as a text box in the notification itself.
    const INLINE: &str = "inline-reply";
    /// The action that opens a text box of ours, where there is no such thing.
    const ASK: &str = "ask";

    #[zbus::proxy(
        interface = "org.freedesktop.Notifications",
        default_service = "org.freedesktop.Notifications",
        default_path = "/org/freedesktop/Notifications"
    )]
    trait Notifications {
        #[allow(clippy::too_many_arguments)]
        async fn notify(
            &self,
            app_name: &str,
            replaces_id: u32,
            app_icon: &str,
            summary: &str,
            body: &str,
            actions: &[&str],
            hints: HashMap<&str, Variant<'_>>,
            expire_timeout: i32,
        ) -> zbus::Result<u32>;
        async fn close_notification(&self, id: u32) -> zbus::Result<()>;
        async fn get_capabilities(&self) -> zbus::Result<Vec<String>>;
        #[zbus(signal)]
        fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;
        #[zbus(signal)]
        fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
        #[zbus(signal)]
        fn notification_replied(&self, id: u32, text: String) -> zbus::Result<()>;
    }

    /// The tray, and the notices it was given.
    struct Tray {
        bus: NotificationsProxy<'static>,
        /// The name the notifications come under: aq, and which computer's.
        app: String,
        /// The text of a notification is read as markup.
        markup: bool,
        inline: bool,
        zenity: bool,
        /// Every notice there is, with its notification until that is closed.
        known: Vec<(Notice, Option<u32>)>,
    }

    impl Tray {
        async fn new(host: Option<&str>) -> Result<Tray> {
            let conn = zbus::Connection::session()
                .await
                .context("no desktop session to show notifications in")?;
            let bus = NotificationsProxy::new(&conn).await?;
            let caps = bus
                .get_capabilities()
                .await
                .context("this desktop has no notification service")?;
            let can = |c: &str| caps.iter().any(|have| have == c);
            Ok(Tray {
                bus,
                app: host.map_or("aq".into(), |h| format!("aq · {h}")),
                markup: can("body-markup"),
                inline: can(INLINE),
                zenity: crate::config::on_path("zenity"),
                known: Vec::new(),
            })
        }

        /// Closes the notifications of notices that went and shows the new
        /// ones. One you closed yourself stays closed.
        async fn update(&mut self, list: Vec<Notice>) -> Result<()> {
            let (keep, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.known)
                .into_iter()
                .partition(|(n, _)| list.contains(n));
            self.known = keep;
            self.close(gone).await;
            for n in list {
                if !self.known.iter().any(|(k, _)| *k == n) {
                    let id = self.show(&n).await?;
                    self.known.push((n, Some(id)));
                }
            }
            Ok(())
        }

        async fn close(&self, notices: Vec<(Notice, Option<u32>)>) {
            for id in notices.into_iter().filter_map(|(_, id)| id) {
                // One the desktop closed meanwhile is an error, and closed.
                let _ = self.bus.close_notification(id).await;
            }
        }

        async fn show(&self, n: &Notice) -> Result<u32> {
            let keys: Vec<String> = (0..n.buttons.len()).map(|i| i.to_string()).collect();
            let mut actions: Vec<&str> = Vec::new();
            for (key, label) in keys.iter().zip(&n.buttons) {
                actions.extend([key.as_str(), label.as_str()]);
            }
            if n.reply && self.inline {
                actions.extend([INLINE, "Reply"]);
            } else if n.reply && self.zenity && n.buttons.len() < MAX_BUTTONS {
                actions.extend([ASK, "Reply…"]);
            }
            // One that takes an answer waits for it.
            let expires = if actions.is_empty() { -1 } else { 0 };
            self.post(&n.title, &n.body, &actions, expires).await
        }

        async fn post(
            &self,
            title: &str,
            body: &str,
            actions: &[&str],
            expires: i32,
        ) -> Result<u32> {
            let body = if self.markup {
                body.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            } else {
                body.to_string()
            };
            self.bus
                .notify(
                    &self.app,
                    0,
                    "utilities-terminal",
                    title,
                    &body,
                    actions,
                    HashMap::new(),
                    expires,
                )
                .await
                .context("showing a notification")
        }

        /// The notice of notification `id`, which is closed now.
        fn take(&mut self, id: u32) -> Option<Notice> {
            let (n, slot) = self.known.iter_mut().find(|(_, i)| *i == Some(id))?;
            *slot = None;
            Some(n.clone())
        }
    }

    /// Asks for a reply to `n` in a small window of its own.
    fn ask(n: Notice, tx: UnboundedSender<(String, String)>) {
        tokio::spawn(async move {
            let out = Command::new("zenity")
                .args(["--entry", "--width=480"])
                .arg(format!("--title={}", n.title))
                .arg(format!("--text={}", n.body))
                .stderr(Stdio::null())
                .output()
                .await;
            if let Ok(out) = out
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let _ = tx.send((n.id, text));
            }
        });
    }

    /// The command that gives the notices of the aq on `host`, or here.
    fn link(host: Option<&str>, quiet: bool) -> Result<Child> {
        let mut cmd = match host {
            Some(host) => {
                let mut c = Command::new("ssh");
                // Notices a dead link within a minute, as after a sleep.
                c.args(["-T", "-o", "ServerAliveInterval=15", "--", host, REMOTE]);
                c
            }
            None => {
                let mut c = Command::new(std::env::current_exe().context("finding aq")?);
                c.args(["notify", "--pipe"]);
                c
            }
        };
        if quiet {
            cmd.stderr(Stdio::null());
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("starting the link to aq")
    }

    async fn send(stdin: &mut ChildStdin, id: String, answer: Answer) -> Result<()> {
        let mut line = serde_json::to_string(&HookRequest::Answer { id, answer })?;
        line.push('\n');
        // A link that broke is started again; the notice is still there then.
        let _ = stdin.write_all(line.as_bytes()).await;
        Ok(())
    }

    /// Shows the notices of the aq on `host`, or of the one here, until
    /// `stop`. `quiet` says nothing on the terminal, which aq itself has.
    pub async fn run(
        host: Option<String>,
        quiet: bool,
        stop: impl Future<Output = ()>,
    ) -> Result<()> {
        let mut tray = Tray::new(host.as_deref()).await?;
        let result = serve(&mut tray, host.as_deref(), quiet, stop).await;
        let known = std::mem::take(&mut tray.known);
        tray.close(known).await;
        result
    }

    /// `stop` is only looked at between steps, so a notification just shown
    /// is always known, and closed.
    async fn serve(
        tray: &mut Tray,
        host: Option<&str>,
        quiet: bool,
        stop: impl Future<Output = ()>,
    ) -> Result<()> {
        tokio::pin!(stop);
        let mut pressed = tray.bus.receive_action_invoked().await?;
        let mut replied = tray.bus.receive_notification_replied().await?;
        let mut closed = tray.bus.receive_notification_closed().await?;
        let (tx, mut typed) = unbounded_channel();
        let place = host.unwrap_or("this computer");
        loop {
            let mut child = link(host, quiet)?;
            let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                bail!("the link to aq has no pipes");
            };
            let mut lines = BufReader::new(stdout).lines();
            loop {
                tokio::select! {
                    // Before `closed`, which follows each press.
                    biased;
                    () = &mut stop => return Ok(()),
                    line = lines.next_line() => {
                        let Ok(Some(line)) = line else { break };
                        match serde_json::from_str(&line) {
                            Ok(HookReply::Notices { list }) => tray.update(list).await?,
                            Ok(HookReply::Note { ok: false, text }) => {
                                tray.post("Not answered", &text, &[], -1).await?;
                            }
                            Ok(HookReply::NoDecision) if !quiet => {
                                println!("Showing notifications from {place}. Ctrl-C stops.");
                            }
                            _ => {}
                        }
                    }
                    Some(s) = pressed.next() => {
                        let args = s.args()?;
                        let Some(n) = tray.take(args.id) else { continue };
                        // Some desktops leave it open after a press.
                        let _ = tray.bus.close_notification(args.id).await;
                        match args.action_key.parse() {
                            Ok(i) => send(&mut stdin, n.id, Answer::Button(i)).await?,
                            Err(_) if args.action_key == ASK => ask(n, tx.clone()),
                            Err(_) => {}
                        }
                    }
                    Some(s) = replied.next() => {
                        let args = s.args()?;
                        let Some(n) = tray.take(args.id) else { continue };
                        let _ = tray.bus.close_notification(args.id).await;
                        send(&mut stdin, n.id, Answer::Text(args.text.clone())).await?;
                    }
                    Some(s) = closed.next() => {
                        tray.take(s.args()?.id);
                    }
                    Some((id, text)) = typed.recv() => {
                        send(&mut stdin, id, Answer::Text(text)).await?;
                    }
                }
            }
            let status = child.wait().await.context("waiting for the link to aq")?;
            match (host, status.code()) {
                (Some(host), Some(code)) if code != SSH_FAILED && code != 0 => bail!(
                    "aq on {host} could not start: install it there, or update it to the version here"
                ),
                _ => {}
            }
            if !quiet {
                eprintln!("The link to {place} broke. Trying again.");
            }
            tokio::select! {
                () = &mut stop => return Ok(()),
                () = tokio::time::sleep(RETRY) => {}
            }
        }
    }
}
