use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use aq::agents::TmuxConn;
use aq::hook::{DEFAULT_DEADLINE_SECS, HookEvent};
use aq::model::AgentKind;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "aq",
    version,
    about = "Session manager and review panel for coding agents in tmux"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// An agent's hook entry point
    Hook {
        event: HookEvent,
        /// The agent whose hook this is
        #[arg(long, value_enum, default_value_t = AgentKind::Claude)]
        agent: AgentKind,
        /// Seconds to wait for an answer before giving up
        #[arg(long, default_value_t = DEFAULT_DEADLINE_SECS)]
        deadline_secs: u64,
    },
    /// Add aq's hooks to the settings of each agent installed (Claude Code,
    /// Codex, Antigravity, pi). It shows what it would add and asks first
    Setup {
        /// Write without asking
        #[arg(long)]
        yes: bool,
    },
    /// Ask another Claude session to do something; you approve it in aq
    /// first. With no arguments, lists the sessions it can tell.
    Tell {
        /// The session: its project name, as its tab shows it
        to: Option<String>,
        /// What to ask it
        #[arg(trailing_var_arg = true)]
        message: Vec<String>,
    },
    /// Show a desktop notification here for each card that waits in the aq
    /// on another computer, and answer it from there. An aq on a desktop
    /// does this for itself
    Notify {
        /// The computer aq runs on, as you give it to ssh; this one if left out
        host: Option<String>,
        /// Give this computer's cards on stdout, for the `aq notify` that
        /// started this
        #[arg(long, hide = true, conflicts_with = "host")]
        pipe: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        // A hook must never fail Claude: exit 2 from PreToolUse would block
        // every edit. Say what was wrong on stderr and give no decision.
        Err(e) if std::env::args_os().nth(1).is_some_and(|a| a == "hook") => {
            eprintln!("aq hook: {e}");
            return Ok(());
        }
        Err(e) => e.exit(),
    };
    match cli.command {
        None => {
            let conn = Arc::new(TmuxConn::default());
            let _open = OpenFlag::set();
            tokio::runtime::Runtime::new()?.block_on(aq::runtime::run(aq::config::paths(), conn))
        }
        Some(Command::Hook {
            event,
            agent,
            deadline_secs,
        }) => {
            hook(agent, event, Duration::from_secs(deadline_secs));
            Ok(())
        }
        Some(Command::Setup { yes }) => {
            let home = std::env::var_os("HOME").context("HOME is not set")?;
            let ask = |lines: &[String]| {
                println!("{}", lines.join("\n"));
                print!("Add them? [y/N] ");
                let _ = std::io::stdout().flush();
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                matches!(answer.trim(), "y" | "Y" | "yes")
            };
            let out = aq::setup::run(home.as_ref(), aq::config::on_path, yes, ask)?;
            println!("{}", out.join("\n"));
            let out = aq::setup::offer_push_rules(home.as_ref(), aq::config::on_path, yes, ask)?;
            if !out.is_empty() {
                println!("{}", out.join("\n"));
            }
            Ok(())
        }
        Some(Command::Notify { pipe: true, .. }) => aq::tray::pipe(),
        Some(Command::Notify { host, .. }) => {
            let stop = async {
                let _ = tokio::signal::ctrl_c().await;
            };
            tokio::runtime::Runtime::new()?.block_on(aq::tray::run(host, false, stop))
        }
        Some(Command::Tell { to, message }) => {
            let pane = aq::hook::tmux_pane();
            let req = match to {
                None => aq::ipc::HookRequest::Tellable { pane },
                Some(to) => aq::ipc::HookRequest::Tell {
                    pane,
                    to,
                    text: message.join(" "),
                },
            };
            let (ok, text) = aq::hook::tell(&aq::config::paths().socket, &req);
            if ok {
                println!("{text}");
                Ok(())
            } else {
                eprintln!("aq tell: {text}");
                std::process::exit(1);
            }
        }
    }
}

/// Marks aq as open in tmux until dropped, panics included.
struct OpenFlag;

impl OpenFlag {
    fn set() -> Self {
        aq::agents::tmux::mark_open(true);
        OpenFlag
    }
}

impl Drop for OpenFlag {
    fn drop(&mut self) {
        aq::agents::tmux::mark_open(false);
    }
}

/// Prints only the decision JSON on stdout and always exits 0, so a broken
/// hook never gets in the agent's way. Errors go to stderr.
fn hook(agent: AgentKind, event: HookEvent, deadline: Duration) {
    match aq::hook::run_hook(agent, event, std::io::stdin().lock(), deadline) {
        Ok(Some(json)) => {
            if let Err(e) = writeln!(std::io::stdout(), "{json}") {
                eprintln!("aq hook: writing the decision: {e}");
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("aq hook: {e:#}"),
    }
}
