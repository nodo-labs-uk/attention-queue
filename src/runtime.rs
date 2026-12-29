//! The impure shell around `App::update`: terminal, agent polling, key input,
//! rendering and effects.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::RecvTimeoutError;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{self, Event};
use ratatui::DefaultTerminal;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedSender, channel, unbounded_channel};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::agents::tmux::PopupLook;
use crate::agents::{AgentConn, Checkouts};
use crate::app::{App, Effect, MouseKind, Msg, ReviewRequest};
use crate::config::{Config, Paths};
use crate::edit::apply_edit;
use crate::flag::candidate::{Action, candidates, is_flag_tool};
use crate::flag::facts::{Cli, Me};
use crate::git;
use crate::highlight::Highlighter;
use crate::ipc::{self, HookReply, HookRequest};
use crate::llm::{AgentCli, Children, Llm, LlmJob, run_job};
use crate::model::{AgentId, Checkout, Mode};
use crate::new_session::DirListing;
use crate::persist::{self, SavedState};
use crate::quiz::{CodeRequest, snippet};
use crate::shell::{SnapshotRequest, Taken};
use crate::step::PendingEdit;
use crate::theme::load_themes;
use crate::transcript::description_before;

const AGENT_POLL: Duration = Duration::from_secs(1);
const TICK: Duration = Duration::from_secs(1);
/// At most 30 frames a second.
const FRAME: Duration = Duration::from_millis(33);
/// How often the whole screen is written again, for text that reached the
/// terminal past aq, such as a broadcast from `wall` or `shutdown`.
const REPAINT: Duration = Duration::from_secs(5);
/// Saved state is written at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// How long quitting waits for saves and sends still running.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// How long quitting waits for the notifications still showing to close.
const TRAY_WAIT: Duration = Duration::from_secs(1);
/// Files larger than this are not read for a step card.
const READ_MAX: u64 = 10 * 1024 * 1024;

/// The user's GitHub login and orgs, once `gh` has given them, for the run
/// of aq.
static ME: std::sync::Mutex<Option<Me>> = std::sync::Mutex::new(None);

pub async fn run(paths: Paths, conn: Arc<dyn AgentConn>) -> Result<()> {
    // Loaded before raw mode: bad theme files warn on stderr.
    let config = Config::load(&paths.config_file)?;
    crate::flag::set_ours(config.inside.clone(), config.outside.clone());
    let themes = load_themes(&paths.themes_dir);
    let mut app = App::new(config, themes);
    app.start_tour_if_new();
    // Before raw mode, so "aq is already running" shows on the terminal.
    let listener = ipc::listen(&paths.socket)?;
    match persist::load(&persist::state_file(&paths)) {
        Ok(state) => app.restore(state),
        Err(e) => app.set_status(format!("Could not read saved state: {e:#}")),
    }

    // Installs a panic hook that leaves raw mode and the alternate screen.
    let mut terminal = ratatui::try_init().context("starting the terminal")?;
    // For the wheel. Selecting text then takes Shift, as in most TUIs.
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableMouseCapture);
    // A paste then arrives whole, never as keys that could act on a card.
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableBracketedPaste);
    // A card needs no notification while you look at aq.
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::EnableFocusChange);
    let (result, background) = event_loop(&mut terminal, &mut app, &paths, conn, listener).await;
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableFocusChange);
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableMouseCapture);
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    let _ = std::fs::remove_file(&paths.socket);
    if let Some(e) = background.finish(QUIT_WAIT) {
        eprintln!("aq: {e}");
    }
    result
}

/// Threads that outlive the event loop, to be wound down after the
/// terminal is back.
struct Background {
    worker: JoinHandle<Option<String>>,
    children: Arc<Children>,
}

impl Background {
    /// Lets queued saves and sends finish, waiting at most `wait`, then
    /// kills the `claude` calls still running. Returns what went wrong.
    fn finish(self, wait: Duration) -> Option<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = self.worker;
        std::thread::spawn(move || {
            let _ = tx.send(worker.join());
        });
        let problem = match rx.recv_timeout(wait) {
            Ok(Ok(save_failed)) => {
                save_failed.map(|e| format!("could not save state on exit: {e}"))
            }
            Ok(Err(_)) => Some("the effect worker had stopped".to_string()),
            Err(_) => Some(format!(
                "saves and sends still running after {} s; quitting anyway",
                wait.as_secs()
            )),
        };
        // `claude` calls still running are of no use once aq is gone.
        self.children.kill_all();
        problem
    }
}

/// The effect worker or the loader is gone, so nothing aq decides can be
/// carried out any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkerGone;

impl std::fmt::Display for WorkerGone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a background worker stopped, so aq cannot carry on")
    }
}

impl std::error::Error for WorkerGone {}

/// Where blocking work goes.
pub(crate) struct Workers {
    /// Effects, done in order.
    jobs: std::sync::mpsc::Sender<Job>,
    /// Reads for hooks, apart from `jobs` so a slow diff, snapshot or send
    /// never holds up an edit.
    loads: std::sync::mpsc::Sender<Load>,
    /// The last frame drawn while a selection is shown, to copy it from.
    screen: Arc<std::sync::Mutex<Option<ratatui::buffer::Buffer>>>,
}

impl Workers {
    fn job(&self, job: Job) -> Result<(), WorkerGone> {
        self.jobs.send(job).map_err(|_| WorkerGone)
    }

    fn load(&self, load: Load) -> Result<(), WorkerGone> {
        self.loads.send(load).map_err(|_| WorkerGone)
    }
}

/// Hooks waiting for an answer, by request id.
type Waiting = HashMap<u64, oneshot::Sender<HookReply>>;

/// Requests the loader is still reading files for, and whether each must be
/// refused if aq stops (an edit or a candidate) rather than left to the
/// window (a permission request).
type Loading = HashMap<u64, bool>;

async fn event_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    paths: &Paths,
    conn: Arc<dyn AgentConn>,
    listener: UnixListener,
) -> (Result<()>, Background) {
    let (tx, mut rx) = unbounded_channel();
    let (ipc_tx, mut ipc_rx) = channel(64);
    tokio::spawn(ipc::accept_loop(listener, ipc_tx));
    let mut waiting = Waiting::new();
    // Requests the loader is still reading files for.
    let mut loading = Loading::new();
    let children = Arc::new(Children::default());
    let llm: Arc<dyn Llm> = Arc::new(AgentCli {
        children: children.clone(),
        engine: crate::llm::engine(&app.config),
    });
    let (jobs, worker) =
        spawn_effect_worker(tx.clone(), conn.clone(), paths.clone(), llm, app.starts);
    let workers = Workers {
        jobs,
        loads: spawn_loader(tx.clone()),
        screen: Default::default(),
    };
    spawn_agent_poll(tx.clone(), conn);
    spawn_key_reader(tx.clone());
    spawn_ticker(tx);
    crate::activity::KEEP_DAYS.store(app.config.activity_log_days, Ordering::Relaxed);
    spawn_activity_log_pruner(crate::activity::log_path(&paths.state_dir));

    let (stop_tray, stopped) = oneshot::channel::<()>();
    let tray = crate::tray::on_desktop().then(|| {
        // Without a notification service there is nothing to show them.
        tokio::spawn(crate::tray::run(None, true, async {
            let _ = stopped.await;
        }))
    });

    let result = serve(
        terminal,
        app,
        &workers,
        &mut waiting,
        &mut loading,
        &mut rx,
        &mut ipc_rx,
    )
    .await;
    if result.is_err() {
        abandon_hooks(app, &mut waiting, &loading);
    }
    if let Some(tray) = tray {
        // It closes the notifications still showing.
        let _ = stop_tray.send(());
        let _ = tokio::time::timeout(TRAY_WAIT, tray).await;
    }
    (result, Background { worker, children })
}

async fn serve(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    workers: &Workers,
    waiting: &mut Waiting,
    loading: &mut Loading,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    ipc_rx: &mut tokio::sync::mpsc::Receiver<ipc::IpcEvent>,
) -> Result<()> {
    let mut hl = Highlighter::new(app.theme());
    let mut hl_theme = app.theme().name.clone();
    let mut dirty = true;
    let mut next_frame = Instant::now();
    // What is on screen, as aq last drew it, and when to write it all again.
    let mut shown: Option<ratatui::buffer::Buffer> = None;
    let mut repaint_at = Instant::now() + REPAINT;
    // Closing aq's window sends SIGHUP: quit as if Q was pressed, so state
    // is saved and the tmux flag aq set is cleared.
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    while !app.quit {
        let reader_due = app.reader_due();
        tokio::select! {
            _ = hangup.recv() => break,
            _ = terminate.recv() => break,
            msg = rx.recv() => {
                let Some(msg) = msg else { break };
                // Ctrl-L writes the whole screen again now, as in a shell.
                if let Msg::Key(k, _) = &msg
                    && k.code == event::KeyCode::Char('l')
                    && k.modifiers.contains(event::KeyModifiers::CONTROL)
                {
                    repaint_at = Instant::now();
                    continue;
                }
                sync_size(terminal, app, workers, waiting)?;
                on_msg(app, msg, workers, waiting, loading)?;
                dirty = true;
            }
            Some(ev) = ipc_rx.recv() => {
                sync_size(terminal, app, workers, waiting)?;
                sweep(app, workers, waiting, loading)?;
                on_ipc(app, ev, workers, waiting, loading)?;
                dirty = true;
            }
            // The fast reader's next word.
            _ = tokio::time::sleep_until(reader_due.map_or(next_frame, Instant::from_std)), if reader_due.is_some() => {
                on_msg(app, Msg::ReadTick(std::time::Instant::now()), workers, waiting, loading)?;
                dirty = true;
            }
            _ = tokio::time::sleep_until(repaint_at) => {
                if let Some(buf) = &shown {
                    repaint(terminal, buf)?;
                    // A frame after it puts the cursor back where a box wants it.
                    dirty = true;
                }
                repaint_at = Instant::now() + REPAINT;
            }
            _ = tokio::time::sleep_until(next_frame), if dirty => {
                if hl_theme != app.theme().name {
                    hl.set_theme(app.theme());
                    hl_theme = app.theme().name.clone();
                }
                sync_size(terminal, app, workers, waiting)?;
                let frame = terminal.draw(|f| crate::ui::draw(f, app, &mut hl))?;
                if app.selection.is_some()
                    && let Ok(mut screen) = workers.screen.lock()
                {
                    *screen = Some(frame.buffer.clone());
                }
                shown = Some(frame.buffer.clone());
                dirty = false;
                next_frame = Instant::now() + FRAME;
            }
        }
    }
    Ok(())
}

/// Copies `text`; what went wrong, if it could not.
fn copy(text: &str) -> Option<Msg> {
    crate::agents::tmux::copy(text)
        .err()
        .map(|e| Msg::EffectFailed(format!("Could not copy: {e:#}")))
}

/// Writes every cell of `buf` to the terminal, whatever ratatui thinks is
/// there already. Nothing is cleared first, so nothing flickers.
fn repaint(terminal: &mut DefaultTerminal, buf: &ratatui::buffer::Buffer) -> std::io::Result<()> {
    use ratatui::backend::Backend;
    // A buffer no drawn cell matches (a private-use character), so the diff
    // is every cell.
    let unknown = ratatui::buffer::Buffer::filled(buf.area, ratatui::buffer::Cell::new("\u{e000}"));
    let backend = terminal.backend_mut();
    backend.draw(unknown.diff(buf).into_iter())?;
    Backend::flush(backend)
}

/// aq cannot go on: every hook gets "no decision" (a permission prompt
/// stays in the window), except step-mode edits and candidates, whose hooks
/// are let go unanswered so the call is refused rather than let through.
fn abandon_hooks(app: &App, waiting: &mut Waiting, loading: &Loading) {
    for (req_id, reply) in waiting.drain() {
        let edit = loading.get(&req_id).copied().unwrap_or_else(|| {
            app.holds_flag(req_id)
                || app.queue.iter().any(|c| {
                    matches!(&c.kind, crate::model::CardKind::Step(s) if s.req_ids.contains(&req_id))
                })
        });
        if !edit {
            let _ = reply.send(HookReply::NoDecision);
        }
    }
}

/// A hook asks something. A tool that already ran, or an edit that cannot
/// touch a step-mode checkout, is answered at once; other requests wait for
/// a card.
fn on_ipc(
    app: &mut App,
    ev: ipc::IpcEvent,
    workers: &Workers,
    waiting: &mut Waiting,
    loading: &mut Loading,
) -> Result<(), WorkerGone> {
    let (req_id, reply) = (ev.req_id, ev.reply);
    // A candidate is checked on its own thread in any mode, never on the
    // step path.
    if let HookRequest::PreTool {
        tool_name,
        tool_input,
        ..
    } = &ev.req
        && is_flag_tool(tool_name)
    {
        let actions = candidates(tool_name, tool_input);
        // The hook only sends candidates; anything else carries on.
        if actions.is_empty() {
            let _ = reply.send(HookReply::NoDecision);
            return Ok(());
        }
        waiting.insert(req_id, reply);
        loading.insert(req_id, true);
        return workers.load(Load::Flag {
            req_id,
            req: ev.req,
            actions,
            at: std::time::SystemTime::now(),
        });
    }
    match ev.req {
        HookRequest::PostTool {
            session_id,
            cwd,
            tool_name,
            tool_input,
        } => {
            // A tool that already ran never waits for an answer. Every one
            // is read: the checkouts a session works in get their cards
            // when its turn ends, whatever its own checkout.
            let _ = reply.send(HookReply::NoDecision);
            workers.load(Load::Post(PostToolReq {
                session_id,
                cwd,
                tool_name,
                tool_input,
            }))?;
            Ok(())
        }
        // An option menu waits for its card in any mode.
        req @ HookRequest::PreTool { .. } if matches!(&req, HookRequest::PreTool { tool_name, .. } if tool_name == crate::choice::TOOL) =>
        {
            waiting.insert(req_id, reply);
            loading.insert(req_id, false);
            workers.load(Load::Permission {
                req_id,
                req,
                at: std::time::SystemTime::now(),
            })
        }
        HookRequest::PreTool {
            session_id,
            transcript_path,
            cwd,
            tool_name,
            tool_use_id,
            tool_input,
            pane: _,
        } => {
            if !may_be_step(&app.config, &cwd, &tool_input) {
                let _ = reply.send(HookReply::NoDecision);
                return Ok(());
            }
            waiting.insert(req_id, reply);
            loading.insert(req_id, true);
            workers.load(Load::Edit {
                req_id,
                req: PreToolReq {
                    session_id,
                    transcript_path,
                    cwd,
                    tool_name,
                    tool_use_id,
                    tool_input,
                },
                config: app.config.clone(),
            })
        }
        req @ (HookRequest::Permission { .. }
        | HookRequest::Tell { .. }
        | HookRequest::Tellable { .. }
        | HookRequest::Notices { .. }
        | HookRequest::Answer { .. }) => {
            waiting.insert(req_id, reply);
            loading.insert(req_id, false);
            workers.load(Load::Permission {
                req_id,
                req,
                at: std::time::SystemTime::now(),
            })
        }
    }
}

/// Whether a tool could touch a step-mode checkout: its cwd or its file
/// lies inside one. Path checks against the config only, no git, so the
/// answer is quick. A false answer is certain; a true one is checked
/// properly once the file is read.
fn may_be_step(config: &Config, cwd: &str, tool_input: &serde_json::Value) -> bool {
    let roots: Vec<&PathBuf> = config
        .modes
        .iter()
        .filter(|(_, m)| **m == Mode::Step)
        .map(|(p, _)| p)
        .collect();
    if roots.is_empty() {
        return false;
    }
    let cwd = Path::new(cwd);
    let mut places = vec![cwd.to_path_buf()];
    places.extend(file_dir(cwd));
    if let Some(f) = edited_file(tool_input) {
        let file = cwd.join(f);
        places.extend(file_dir(&file));
        places.push(file);
    }
    places
        .iter()
        .any(|p| roots.iter().any(|r| p.starts_with(r)))
}

/// The file an edit tool's input names.
fn edited_file(tool_input: &serde_json::Value) -> Option<&str> {
    ["file_path", "notebook_path"]
        .iter()
        .find_map(|k| tool_input.get(k).and_then(serde_json::Value::as_str))
}

/// Tells the app the terminal size when it changed, so it can judge how
/// much of a permission card is on screen.
fn sync_size(
    terminal: &DefaultTerminal,
    app: &mut App,
    workers: &Workers,
    waiting: &mut Waiting,
) -> Result<(), WorkerGone> {
    if let Ok(size) = terminal.size()
        && app.screen != Some((size.width, size.height))
    {
        let (width, height) = (size.width, size.height);
        apply(app, Msg::Resize { width, height }, workers, waiting)?;
    }
    Ok(())
}

/// Runs a message from the runtime's own channel through the app.
fn on_msg(
    app: &mut App,
    msg: Msg,
    workers: &Workers,
    waiting: &mut Waiting,
    loading: &mut Loading,
) -> Result<(), WorkerGone> {
    let loaded = match &msg {
        Msg::PreTool { req_id, .. } | Msg::Ipc { req_id, .. } | Msg::Flag { req_id, .. } => {
            Some(*req_id)
        }
        // Haiku's answer for a grey call, which waited in `loading`.
        Msg::Llm(ev) => app.flag_job_req(ev.card),
        _ => None,
    };
    // Before: a decision sees which hooks still wait.
    sweep(app, workers, waiting, loading)?;
    // An `aq tell` whose sender gave up was reported as not sent, so it
    // must not arrive later.
    if let Msg::Ipc {
        req_id,
        req: HookRequest::Tell { .. },
        ..
    } = &msg
        && !waiting.contains_key(req_id)
    {
        return Ok(());
    }
    apply(app, msg, workers, waiting)?;
    // After: a hook that left while its file was read is reported now that
    // its card exists, so the card keeps its decision for the retry. A grey
    // call has no card until Haiku answers, so it stays until then and is
    // refused if aq stops.
    if let Some(req_id) = loaded
        && !app.awaits_haiku(req_id)
    {
        loading.remove(&req_id);
    }
    sweep(app, workers, waiting, loading)
}

/// Tells the app about hooks that went away without an answer.
fn sweep(
    app: &mut App,
    workers: &Workers,
    waiting: &mut Waiting,
    loading: &Loading,
) -> Result<(), WorkerGone> {
    let gone: Vec<u64> = waiting
        .iter()
        .filter(|(id, reply)| reply.is_closed() && !loading.contains_key(id))
        .map(|(id, _)| *id)
        .collect();
    for req_id in gone {
        waiting.remove(&req_id);
        apply(app, Msg::HookGone { req_id }, workers, waiting)?;
    }
    Ok(())
}

/// Runs `msg` through `update` and carries out its effects.
fn apply(
    app: &mut App,
    msg: Msg,
    workers: &Workers,
    waiting: &mut Waiting,
) -> Result<(), WorkerGone> {
    for effect in app.update(msg) {
        let job = match effect {
            Effect::Send { agent, text, card } => Job::Send { agent, text, card },
            Effect::SaveConfig => Job::SaveConfig(app.config.clone()),
            Effect::ComputeReview(req) => Job::Review(req),
            Effect::Grep { checkout, ident } => Job::Grep { checkout, ident },
            Effect::Snapshot(req) => Job::Snapshot(req),
            Effect::GoToWindow { pane } => Job::GoTo(pane),
            Effect::CapturePane { pane } => Job::Capture(pane),
            Effect::ReadConversation { session_id } => Job::Conversation(session_id),
            Effect::ReadLastMessage {
                agent,
                session_id,
                checkout,
            } => Job::LastMessage(agent, session_id, checkout),
            Effect::ClosePane { pane } => Job::Close(pane),
            Effect::TrustFolder { pane } => Job::Trust(pane),
            Effect::Interrupt { pane } => Job::Interrupt(pane),
            Effect::PickMenu { pane, menu, choice } => Job::PickMenu(pane, menu, choice),
            Effect::Redraw { pane } => Job::Redraw(pane),
            Effect::SwitchModel { agent, model } => Job::SwitchModel(agent, model),
            Effect::Handoff { from, to } => Job::Handoff(from, to),
            Effect::SetPermissionMode { agent, mode } => Job::SetPermissionMode(agent, mode),
            Effect::NewSession {
                agent,
                dir,
                prompt,
                worktree,
            } => Job::NewSession(agent, dir, prompt, worktree),
            Effect::Reopen(sessions) => Job::Reopen(sessions),
            Effect::Restart { agent, session } => Job::Restart(agent, session),
            Effect::RestartLoggedIn {
                agent,
                session,
                carry_on,
            } => Job::RestartLoggedIn(agent, session, carry_on),
            Effect::Login { kind, provider } => {
                Job::Login(kind, provider, crate::ui::popup_look(app))
            }
            Effect::CheckVersions { agents, online } => Job::CheckVersions(agents, online),
            Effect::UpdateAgents(kinds) => Job::UpdateAgents(kinds),
            Effect::ListDirs { typed, base } => Job::ListDirs(typed, base),
            Effect::FindRepos { root } => Job::FindRepos(root),
            Effect::PlanHooks => Job::PlanHooks,
            Effect::WriteHooks(plans) => Job::WriteHooks(plans),
            Effect::OpenWorkspace {
                group,
                dirs,
                system,
            } => Job::OpenWorkspace(group, dirs, system),
            Effect::CopyText(text) => Job::Copy(text),
            Effect::Copy(sel) => {
                let text = workers
                    .screen
                    .lock()
                    .ok()
                    .and_then(|s| s.as_ref().map(|b| crate::ui::selected_text(b, sel)))
                    .unwrap_or_default();
                let (messages, session_id) = app.selected_from();
                Job::CopySelection {
                    text,
                    messages,
                    session_id,
                }
            }
            Effect::Shell {
                dir,
                title,
                session_id,
                command,
            } => Job::Shell(dir, title, session_id, command, crate::ui::popup_look(app)),
            Effect::QuickSession => Job::QuickSession(crate::ui::popup_look(app)),
            Effect::SessionPopup {
                session,
                window,
                pane,
                title,
                command,
                type_it,
            } => Job::SessionPopup {
                session,
                window,
                pane,
                title,
                command,
                type_it,
                look: crate::ui::popup_look(app),
            },
            Effect::Edit { dir, path, line } => {
                Job::Edit(dir, path, line, crate::ui::popup_look(app))
            }
            Effect::ComputeQuiz {
                checkout,
                agent,
                from_tree,
            } => Job::Quiz {
                checkout,
                agent,
                from_tree,
            },
            Effect::ReadPeerChange(req) => Job::PeerChange(req),
            Effect::PeerCheck(job) => Job::PeerCheck(job),
            Effect::StopPeerCheck(checkout) => Job::StopPeerCheck(checkout),
            Effect::PeerReview(job) => Job::PeerReview(job),
            Effect::ReadCode(req) => Job::ReadCode(req),
            Effect::Llm(job) => Job::Llm(job),
            Effect::Btw {
                window,
                index,
                pane,
                question,
            } => Job::Btw {
                window,
                index,
                pane,
                question,
            },
            Effect::FlagFacts { card, cwd, action } => Job::FlagFacts { card, cwd, action },
            Effect::LogFlag(entry) => Job::LogFlag(entry),
            Effect::LogActivity(entry) => Job::LogActivity(entry),
            Effect::ListPrs { dirs } => Job::ListPrs(dirs),
            Effect::OpenPr {
                dir,
                repo,
                number,
                known,
            } => Job::OpenPr {
                dir,
                repo,
                number,
                known,
            },
            Effect::RemovePrWorktree { main, dir } => Job::RemovePrWorktree { main, dir },
            Effect::MergePr {
                main,
                repo,
                number,
                method,
                reviewed,
            } => Job::MergePr {
                main,
                repo,
                number,
                method,
                reviewed,
            },
            Effect::CheckApproval {
                card,
                checkout,
                tree,
            } => Job::CheckApproval {
                card,
                checkout,
                tree,
            },
            Effect::PostReview {
                dir,
                repo,
                number,
                head_sha,
                body,
                card,
                earlier,
            } => Job::PostReview {
                dir,
                repo,
                number,
                head_sha,
                body,
                card,
                earlier,
            },
            Effect::RefreshPr { card, info, main } => Job::RefreshPr { card, info, main },
            Effect::Reply { req_id, decision } => {
                // The hook may have gone; then nobody is listening.
                if let Some(reply) = waiting.remove(&req_id) {
                    let _ = reply.send(decision);
                }
                continue;
            }
        };
        workers.job(job)?;
    }
    if let Some(state) = app.state_to_save() {
        workers.job(Job::SaveState(state))?;
    }
    Ok(())
}

/// Reads for hooks, done in order on the loader thread.
enum Load {
    /// Read what a step card needs. `config` is a snapshot, used only to
    /// skip reading the transcript outside step mode.
    Edit {
        req_id: u64,
        req: PreToolReq,
        config: Config,
    },
    /// Find the checkout a finished tool worked in.
    Post(PostToolReq),
    /// Find the checkout a permission request comes from, for when its
    /// agent is not known.
    Permission {
        req_id: u64,
        req: HookRequest,
        at: std::time::SystemTime,
    },
    /// Check a candidate's `actions`. Done on a thread of its own, so a slow
    /// `gh` never holds up an edit.
    Flag {
        req_id: u64,
        req: HookRequest,
        actions: Vec<Action>,
        at: std::time::SystemTime,
    },
}

/// Reads files for hooks on its own thread, so an edit never waits behind
/// a diff, a snapshot or a send. Stops when the event loop goes.
fn spawn_loader(tx: UnboundedSender<Msg>) -> std::sync::mpsc::Sender<Load> {
    let (loads, rx) = std::sync::mpsc::channel::<Load>();
    std::thread::spawn(move || {
        let mut checkouts = Checkouts::default();
        while let Ok(load) = rx.recv() {
            let msg = match load {
                Load::Edit {
                    req_id,
                    req,
                    config,
                } => Msg::PreTool {
                    req_id,
                    edit: load_edit(req, &config, &mut checkouts),
                    at: std::time::Instant::now(),
                },
                Load::Post(req) => load_post(req, &mut checkouts),
                Load::Permission { req_id, req, at } => {
                    let checkout = match &req {
                        HookRequest::Permission { cwd, .. } | HookRequest::PreTool { cwd, .. } => {
                            checkouts.of(Path::new(cwd))
                        }
                        _ => None,
                    };
                    Msg::Ipc {
                        req_id,
                        req,
                        checkout,
                        at,
                        now: std::time::Instant::now(),
                    }
                }
                Load::Flag {
                    req_id,
                    req,
                    actions,
                    at,
                } => {
                    let HookRequest::PreTool { cwd, .. } = &req else {
                        continue;
                    };
                    let checkout = checkouts.of(Path::new(cwd));
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let verdict = check_flag(&req, actions);
                        let _ = tx.send(Msg::Flag {
                            req_id,
                            req,
                            checkout,
                            verdict,
                            at,
                        });
                    });
                    continue;
                }
            };
            if tx.send(msg).is_err() {
                return;
            }
        }
    });
    loads
}

/// Blocking effect work, done in order on the effect worker.
enum Job {
    Send {
        agent: AgentId,
        text: String,
        card: Option<u64>,
    },
    SaveConfig(Config),
    /// Written at most once a second; the latest state wins.
    SaveState(SavedState),
    Review(ReviewRequest),
    Grep {
        checkout: Checkout,
        ident: String,
    },
    Snapshot(SnapshotRequest),
    PeerChange(crate::peer::PeerRequest),
    PeerCheck(crate::peer::CheckJob),
    StopPeerCheck(Checkout),
    PeerReview(crate::peer::PeerJob),
    GoTo(String),
    Capture(String),
    /// A session's conversation, by session id.
    Conversation(String),
    Close(String),
    Trust(String),
    Interrupt(String),
    PickMenu(String, crate::agents::ScreenMenu, usize),
    Redraw(String),
    SwitchModel(AgentId, &'static str),
    Handoff(crate::persist::OpenSession, crate::model::AgentKind),
    SetPermissionMode(AgentId, &'static str),
    Shell(PathBuf, String, Option<String>, Option<String>, PopupLook),
    QuickSession(PopupLook),
    SessionPopup {
        session: String,
        window: u32,
        pane: String,
        title: String,
        command: &'static str,
        type_it: bool,
        look: PopupLook,
    },
    Edit(PathBuf, PathBuf, u32, PopupLook),
    Copy(String),
    /// The selected rows of the screen, and the messages they may show: a
    /// card's, or those of the session with this id.
    CopySelection {
        text: String,
        messages: Vec<crate::transcript::Said>,
        session_id: Option<String>,
    },
    NewSession(crate::model::AgentKind, PathBuf, Option<String>, bool),
    Reopen(Vec<crate::persist::OpenSession>),
    Restart(AgentId, crate::persist::OpenSession),
    RestartLoggedIn(AgentId, crate::persist::OpenSession, bool),
    Login(crate::model::AgentKind, Option<String>, PopupLook),
    CheckVersions(Vec<(AgentId, crate::model::AgentKind)>, bool),
    UpdateAgents(Vec<crate::model::AgentKind>),
    ListDirs(String, PathBuf),
    FindRepos(PathBuf),
    PlanHooks,
    WriteHooks(Vec<crate::setup::Plan>),
    /// A tmux session's name, the folders to start Claude in there, and
    /// what to add to each one's system prompt.
    OpenWorkspace(String, Vec<PathBuf>, String),
    LastMessage(AgentId, String, Checkout),
    Quiz {
        checkout: Checkout,
        agent: AgentId,
        from_tree: Option<String>,
    },
    ReadCode(CodeRequest),
    /// Started on its own thread: it can take minutes.
    Llm(LlmJob),
    Btw {
        window: u64,
        index: usize,
        pane: String,
        question: String,
    },
    /// Started on its own thread: `gh` can take a while.
    FlagFacts {
        card: u64,
        cwd: PathBuf,
        action: Action,
    },
    LogFlag(serde_json::Value),
    LogActivity(serde_json::Value),
    /// Started on its own thread: `gh` can take a while.
    ListPrs(Vec<PathBuf>),
    /// Started on its own thread: a checkout can take minutes.
    OpenPr {
        dir: PathBuf,
        repo: Option<String>,
        number: u64,
        known: Vec<PathBuf>,
    },
    /// Started on its own thread: `git status` reads the whole worktree.
    /// Started on its own thread: GitHub can take a while.
    MergePr {
        main: PathBuf,
        repo: String,
        number: u64,
        method: crate::config::MergeMethod,
        reviewed: crate::pr::Reviewed,
    },
    /// Started on its own thread: it reads the whole checkout.
    CheckApproval {
        card: u64,
        checkout: Checkout,
        tree: String,
    },
    RemovePrWorktree {
        main: PathBuf,
        dir: PathBuf,
    },
    /// Started on its own thread: `gh` can take a while.
    PostReview {
        dir: PathBuf,
        repo: String,
        number: u64,
        head_sha: String,
        body: serde_json::Value,
        card: u64,
        earlier: Option<crate::pr::app::Uncertain>,
    },
    /// Started on its own thread: a checkout can take minutes.
    RefreshPr {
        card: u64,
        info: crate::pr::PrInfo,
        main: PathBuf,
    },
}

/// Checks a candidate's actions and logs the decision. A failed write to the
/// log is ignored: it must never hold up the decision.
fn check_flag(req: &HookRequest, actions: Vec<Action>) -> crate::flag::Verdict {
    let HookRequest::PreTool {
        cwd,
        transcript_path,
        tool_name,
        tool_input,
        ..
    } = req
    else {
        unreachable!("only a PreTool request is a candidate")
    };
    let mut verdict = crate::flag::check(actions, Path::new(cwd), &ME, &Cli);
    let mut entry = crate::flag::log::entry(tool_name, tool_input, &verdict.decision);
    // What the user's latest prompt approved is not asked about again, nor
    // sent to Haiku; Claude Code's own permission rules still apply.
    if verdict.decision != crate::flag::rules::Decision::Cleared
        && approved(transcript_path)
        && crate::flag::approval_clears(&verdict, own_checkout(&verdict, Path::new(cwd)))
    {
        verdict.decision = crate::flag::rules::Decision::Cleared;
        entry["decision"] = "approved".into();
    }
    let log = crate::flag::log::log_path(&crate::config::paths().state_dir);
    let _ = crate::flag::log::append(&log, &entry);
    verdict
}

/// Whether the session's folder `cwd` is a checkout of a GitHub repo that
/// is the user's, by the user `verdict` was judged against.
fn own_checkout(verdict: &crate::flag::Verdict, cwd: &Path) -> bool {
    let Some(me) = &verdict.me else {
        return false;
    };
    std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["remote", "get-url", "origin"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            crate::flag::facts::parse_github_url(String::from_utf8_lossy(&o.stdout).trim())
        })
        .is_some_and(|(owner, repo)| me.repo_inside(&format!("{owner}/{repo}")))
}

/// Whether the latest prompt in `transcript` approves what the session
/// proposed.
fn approved(transcript: &str) -> bool {
    let said = crate::transcript::conversation(Path::new(transcript)).unwrap_or_default();
    let last = said.iter().rev().find_map(|s| match s {
        crate::transcript::Said::User(text) => Some(text),
        _ => None,
    });
    last.is_some_and(|text| crate::flag::approves(text))
}

/// The fields of `HookRequest::PostTool`.
struct PostToolReq {
    session_id: String,
    cwd: String,
    tool_name: String,
    tool_input: serde_json::Value,
}

/// The fields of `HookRequest::PreTool`.
struct PreToolReq {
    session_id: String,
    transcript_path: String,
    cwd: String,
    tool_name: String,
    tool_use_id: String,
    tool_input: serde_json::Value,
}

/// Runs effects off the event loop, one at a time so they land in order,
/// except LLM calls, which each get a thread so nothing waits behind them.
/// Saved state is written at most once every `SAVE_EVERY`, and once more on
/// the way out if a write is due. Failures come back as `Msg::EffectFailed`.
fn spawn_effect_worker(
    tx: UnboundedSender<Msg>,
    conn: Arc<dyn AgentConn>,
    paths: Paths,
    llm: Arc<dyn Llm>,
    // The agent new sessions run.
    starts: crate::model::AgentKind,
) -> (std::sync::mpsc::Sender<Job>, JoinHandle<Option<String>>) {
    let (jobs, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let state_file = persist::state_file(&paths);
        // Copies for peer reviews that aq was closed on.
        let copies = paths.state_dir.join("peer");
        let _ = std::fs::remove_dir_all(&copies);
        let save = |state: &SavedState| {
            persist::save(&state_file, state)
                .err()
                .map(|e| format!("{e:#}"))
        };
        // The last check started in each project, at most one of them running.
        let mut checks: HashMap<PathBuf, Arc<Children>> = HashMap::new();
        // The latest state not written yet, and when it is due.
        let mut due: Option<(SavedState, std::time::Instant)> = None;
        loop {
            let next = match &due {
                Some((_, at)) => {
                    rx.recv_timeout(at.saturating_duration_since(std::time::Instant::now()))
                }
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let job = match next {
                Ok(job) => job,
                Err(e) => {
                    let failed = due.take().and_then(|(state, _)| save(&state));
                    match e {
                        RecvTimeoutError::Timeout => {
                            if let Some(e) = failed {
                                let _ = tx.send(Msg::StateSaveFailed(e));
                            }
                            continue;
                        }
                        // aq is closing: the caller reports this once the
                        // terminal is back.
                        RecvTimeoutError::Disconnected => {
                            checks.values().for_each(|c| c.kill_all());
                            return failed;
                        }
                    }
                }
            };
            let msg = match job {
                Job::SaveState(state) => {
                    let at = due.map_or_else(|| std::time::Instant::now() + SAVE_EVERY, |d| d.1);
                    due = Some((state, at));
                    None
                }
                Job::Send { agent, text, card } => {
                    let sent = if conn.is_alive(&agent) {
                        conn.send_text(&agent, &text)
                            .map_err(|e| format!("Could not send to {}: {e:#}", agent.pane))
                    } else {
                        Err("agent gone".to_string())
                    };
                    match (card, sent) {
                        (Some(card), Ok(())) => Some(Msg::SendDone { card }),
                        (Some(card), Err(error)) => Some(Msg::SendFailed { card, error }),
                        (None, Ok(())) => None,
                        (None, Err(e)) => Some(Msg::EffectFailed(e)),
                    }
                }
                Job::SaveConfig(config) => {
                    crate::activity::KEEP_DAYS.store(config.activity_log_days, Ordering::Relaxed);
                    config.save(&paths.config_file)
                }
                .err()
                .map(|e| Msg::EffectFailed(format!("Could not save settings: {e:#}"))),
                Job::Review(req) => Some(compute_review(req)),
                Job::Quiz {
                    checkout,
                    agent,
                    from_tree,
                } => Some(compute_quiz(checkout, agent, from_tree)),
                Job::PeerChange(req) => {
                    let (id, checkout) = (req.id, req.checkout.clone());
                    let result = read_peer_change(req);
                    Some(Msg::PeerChange {
                        id,
                        checkout,
                        result,
                    })
                }
                Job::PeerCheck(job) => {
                    let running = Arc::new(Children::default());
                    if let Some(old) = checks.insert(job.checkout.0.clone(), running.clone()) {
                        old.kill_all();
                    }
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(peer_check(job, crate::llm::CHECK_TIMEOUT, &running));
                    });
                    None
                }
                Job::StopPeerCheck(checkout) => {
                    if let Some(running) = checks.remove(&checkout.0) {
                        running.kill_all();
                    }
                    None
                }
                Job::PeerReview(job) => {
                    let (llm, tx, dir) = (llm.clone(), tx.clone(), copies.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(peer_review(&*llm, &dir, job));
                    });
                    None
                }
                Job::ReadCode(req) => Some(read_code(req)),
                Job::NewSession(agent, dir, prompt, worktree) => {
                    let dir = expand_home(&dir);
                    let installed = || {
                        anyhow::ensure!(
                            crate::config::on_path(agent.program()),
                            "{} is not installed or is not on PATH",
                            agent.program()
                        );
                        Ok(())
                    };
                    match installed()
                        .and_then(|()| {
                            std::fs::create_dir_all(&dir)
                                .with_context(|| format!("making {}", dir.display()))
                        })
                        .and_then(|()| {
                            crate::agents::tmux::new_session(
                                agent,
                                &dir,
                                prompt.as_deref(),
                                worktree,
                            )
                        }) {
                        Ok(pane) => {
                            watch_trust(pane, dir, tx.clone());
                            None
                        }
                        Err(e) => Some(Msg::EffectFailed(format!(
                            "Could not start {}: {e:#}",
                            agent.product()
                        ))),
                    }
                }
                Job::FindRepos(asked) => {
                    let root = expand_home(&asked);
                    let repos = find_repos(&root);
                    Some(Msg::Repos { asked, root, repos })
                }
                Job::PlanHooks => {
                    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
                    let (mut plans, mut skipped) = (Vec::new(), Vec::new());
                    for plan in crate::setup::plans(&home, crate::config::on_path) {
                        match plan {
                            Ok(plan) => plans.push(plan),
                            Err(e) => skipped.push(format!("{e:#}")),
                        }
                    }
                    Some(Msg::HooksPlanned { plans, skipped })
                }
                Job::WriteHooks(plans) => {
                    let failed: Vec<String> = plans
                        .iter()
                        .filter_map(|p| crate::setup::write(p).err())
                        .map(|e| format!("{e:#}"))
                        .collect();
                    Some(Msg::EffectFailed(if failed.is_empty() {
                        "Hooks added: restart the sessions that are running".into()
                    } else {
                        format!("Could not add the hooks: {}", failed.join("; "))
                    }))
                }
                // A folder that is gone (a worktree removed) is left out:
                // its conversation is filed under that folder.
                Job::Reopen(sessions) => {
                    let failed: Vec<String> = sessions
                        .iter()
                        .filter(|s| !s.dir.is_dir() || crate::agents::tmux::resume_in(s).is_err())
                        .map(|s| s.window.clone())
                        .collect();
                    (!failed.is_empty()).then(|| {
                        Msg::EffectFailed(format!("Could not reopen {}", failed.join(", ")))
                    })
                }
                Job::OpenWorkspace(group, dirs, system) => {
                    let mut failed = Vec::new();
                    for dir in dirs {
                        match crate::agents::tmux::new_session_in(starts, &group, &dir, &system) {
                            Ok(pane) => watch_trust(pane, dir, tx.clone()),
                            Err(e) => failed.push(format!("{}: {e:#}", dir.display())),
                        }
                    }
                    (!failed.is_empty()).then(|| {
                        Msg::EffectFailed(format!(
                            "Could not start {} in {}",
                            starts.name(),
                            failed.join("; ")
                        ))
                    })
                }
                Job::ListDirs(typed, base) => Some(Msg::Dirs(list_dirs(typed, &base))),
                // Only when the transcript ends on words of Claude's: after a
                // tool call or a message of yours, the turn is not over.
                Job::LastMessage(agent, session_id, checkout) => {
                    crate::transcript::find(&session_id)
                        .and_then(|p| crate::transcript::conversation(&p).ok())
                        .and_then(|said| match said.into_iter().next_back() {
                            Some(crate::transcript::Said::Claude(text)) => Some(text),
                            _ => None,
                        })
                        .map(|text| Msg::LastMessage {
                            agent,
                            checkout,
                            text,
                            at: std::time::SystemTime::now(),
                        })
                }
                Job::Restart(agent, session) => {
                    crate::agents::tmux::restart_in(&agent.pane, agent.pid, &session)
                        .err()
                        .map(|e| Msg::RestartFailed {
                            window: session.window.clone(),
                            error: format!("{e:#}"),
                        })
                }
                Job::RestartLoggedIn(agent, session, carry_on) => {
                    crate::agents::tmux::restart_logged_in(
                        &agent.pane,
                        agent.pid,
                        &session,
                        carry_on,
                    )
                    .err()
                    .map(|e| Msg::RestartFailed {
                        window: session.window.clone(),
                        error: format!("{e:#}"),
                    })
                }
                Job::Login(kind, provider, look) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let result =
                            crate::agents::tmux::popup_login(kind, provider.as_deref(), &look)
                                .map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::LoginDone {
                            kind,
                            provider,
                            result,
                        });
                    });
                    None
                }
                // npm and the updaters can take a while: apart from the
                // other jobs.
                Job::CheckVersions(agents, online) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let versions = crate::update::check(online);
                        let stale = crate::update::stale(&agents, &versions);
                        let _ = tx.send(Msg::Versions {
                            versions,
                            stale,
                            online,
                        });
                    });
                    None
                }
                Job::UpdateAgents(kinds) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Msg::Updated(crate::update::run(&kinds)));
                    });
                    None
                }
                Job::Copy(text) => copy(&text),
                Job::CopySelection {
                    text,
                    mut messages,
                    session_id,
                } => {
                    let transcript = session_id.and_then(|id| crate::transcript::find(&id));
                    if let Some(path) = transcript {
                        // Unread, the rows are copied as they show.
                        messages = crate::transcript::conversation(&path).unwrap_or_default();
                    }
                    copy(&crate::selection::as_written(&text, &messages).unwrap_or(text))
                }
                // Waited on apart, as the shell is.
                Job::QuickSession(look) => {
                    let tx = tx.clone();
                    let dir = paths.quick_dir.clone();
                    std::thread::spawn(move || {
                        let note = crate::agents::tmux::popup_quick(starts, &dir, &look)
                            .unwrap_or_else(|e| {
                                Some(format!("Could not open a quick session: {e:#}"))
                            });
                        if let Some(note) = note {
                            let _ = tx.send(Msg::EffectFailed(note));
                        }
                    });
                    None
                }
                // The popup lasts as long as the shell, so it is waited on
                // apart from the other jobs.
                Job::Shell(dir, title, session_id, command, look) => {
                    let tx = tx.clone();
                    let zsh_dir = paths.socket.with_file_name("aq-shell");
                    std::thread::spawn(move || {
                        let typed = command.or_else(|| {
                            session_id
                                .and_then(|s| crate::transcript::find(&s))
                                .and_then(|p| crate::transcript::conversation(&p).ok())
                                .and_then(|said| crate::transcript::last_command(&said))
                        });
                        let r = crate::agents::tmux::popup_shell(
                            &dir,
                            &title,
                            typed.as_deref(),
                            &zsh_dir,
                            &look,
                        );
                        if let Err(e) = r {
                            let _ = tx
                                .send(Msg::EffectFailed(format!("Could not open a shell: {e:#}")));
                        }
                    });
                    None
                }
                // Waited on apart, as the shell is.
                Job::SessionPopup {
                    session,
                    window,
                    pane,
                    title,
                    command,
                    type_it,
                    look,
                } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let r = crate::agents::tmux::popup_session(
                            &session, window, &pane, &title, command, type_it, &look,
                        );
                        if let Err(e) = r {
                            let _ = tx.send(Msg::EffectFailed(format!(
                                "Could not open {command}: {e:#}"
                            )));
                        }
                    });
                    None
                }
                Job::Edit(dir, path, line, look) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = crate::agents::tmux::popup_editor(&dir, &path, line, &look)
                        {
                            let _ = tx.send(Msg::EffectFailed(format!(
                                "Could not open an editor: {e:#}"
                            )));
                        }
                    });
                    None
                }
                Job::Btw {
                    window,
                    index,
                    pane,
                    question,
                } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let result = crate::agents::tmux::ask_btw(&pane, &question)
                            .map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::Btw {
                            window,
                            index,
                            pane,
                            result,
                        });
                    });
                    None
                }
                Job::Llm(job) if job.streams() => {
                    let (llm, tx) = (llm.clone(), tx.clone());
                    std::thread::spawn(move || {
                        let (card, kind) = (job.card, job.kind.clone());
                        let sender = std::sync::Mutex::new(tx.clone());
                        // A redraw for every few words is enough.
                        let last = std::sync::Mutex::new(None::<Instant>);
                        let on_text: crate::llm::OnText = Arc::new(move |text: &str| {
                            let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                            if last.is_some_and(|t| t.elapsed() < Duration::from_millis(80)) {
                                return;
                            }
                            *last = Some(Instant::now());
                            let _ = sender.lock().unwrap_or_else(|e| e.into_inner()).send(
                                Msg::LlmPartial {
                                    card,
                                    kind: kind.clone(),
                                    text: text.to_string(),
                                },
                            );
                        });
                        let result = llm
                            .run_streaming(&job, on_text)
                            .map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::Llm(crate::llm::LlmEvent {
                            card: job.card,
                            kind: job.kind,
                            result,
                        }));
                    });
                    None
                }
                Job::Llm(job) => {
                    let (llm, tx) = (llm.clone(), tx.clone());
                    std::thread::spawn(move || {
                        let _ = tx.send(Msg::Llm(run_job(&*llm, job)));
                    });
                    None
                }
                Job::FlagFacts { card, cwd, action } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let result = crate::flag::me(&ME, &Cli, &cwd)
                            .map(|me| (crate::flag::facts::gather(&action, &cwd, &me, &Cli), me))
                            .map_err(|e| format!("Could not look up your GitHub login: {e:#}"));
                        let _ = tx.send(Msg::FlagFacts { card, result });
                    });
                    None
                }
                Job::ListPrs(dirs) => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let result =
                            crate::flag::me(&ME, &Cli, dirs.first().map_or(Path::new("."), |d| d))
                                .map_err(|e| format!("Could not look up your GitHub login: {e:#}"))
                                .and_then(|me| {
                                    crate::pr::list_all(&Cli, &dirs, &me)
                                        .map_err(|e| format!("{e:#}"))
                                });
                        let _ = tx.send(Msg::PrList(result));
                    });
                    None
                }
                Job::OpenPr {
                    dir,
                    repo,
                    number,
                    known,
                } => {
                    let tx = tx.clone();
                    let state_dir = paths.state_dir.clone();
                    std::thread::spawn(move || {
                        let result = crate::flag::me(&ME, &Cli, &dir)
                            .and_then(|me| {
                                crate::pr::open(
                                    &Cli,
                                    &dir,
                                    repo.as_deref(),
                                    number,
                                    &known,
                                    &me,
                                    &state_dir,
                                )
                            })
                            .map_err(|e| format!("Could not open PR #{number}: {e:#}"));
                        let _ = tx.send(Msg::PrOpened {
                            asked: (repo, number),
                            result,
                        });
                    });
                    None
                }
                Job::MergePr {
                    main,
                    repo,
                    number,
                    method,
                    reviewed,
                } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let merged =
                            crate::pr::merge(&Cli, &main, &repo, number, method, &reviewed);
                        let said = match merged {
                            Ok(()) => format!("Merged PR #{number} by {}", method.name()),
                            Err(e) => format!("Could not merge PR #{number}: {e:#}"),
                        };
                        let _ = tx.send(Msg::EffectFailed(said));
                    });
                    None
                }
                Job::CheckApproval {
                    card,
                    checkout,
                    tree,
                } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        let moved = git::snapshot_tree(&checkout)
                            .map(|now| now != tree)
                            .map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::ApprovalChecked { card, tree, moved });
                    });
                    None
                }
                Job::RemovePrWorktree { main, dir } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = crate::pr::checkout::remove(&Cli, &main, &dir) {
                            let _ =
                                tx.send(Msg::EffectFailed(format!("The worktree is kept: {e:#}")));
                        }
                    });
                    None
                }
                Job::PostReview {
                    dir,
                    repo,
                    number,
                    head_sha,
                    body,
                    card,
                    earlier,
                } => {
                    let tx = tx.clone();
                    std::thread::spawn(move || {
                        use crate::pr::PostError;
                        let started = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs());
                        let result = match earlier {
                            None => crate::pr::post_review(
                                &Cli, &dir, &repo, number, &head_sha, &body, None, started,
                            ),
                            Some(earlier) => match crate::flag::me(&ME, &Cli, &dir) {
                                Ok(me) => crate::pr::post_review(
                                    &Cli,
                                    &dir,
                                    &repo,
                                    number,
                                    &head_sha,
                                    &body,
                                    Some(crate::pr::Earlier {
                                        login: &me.login,
                                        since: earlier.started,
                                        heads: &earlier.heads,
                                    }),
                                    started,
                                ),
                                Err(e) => Err(PostError::NotPosted(format!(
                                    "Could not look up your GitHub login: {e:#}"
                                ))),
                            },
                        };
                        let _ = tx.send(Msg::ReviewPosted { card, result });
                    });
                    None
                }
                Job::RefreshPr { card, info, main } => {
                    let tx = tx.clone();
                    let state_dir = paths.state_dir.clone();
                    std::thread::spawn(move || {
                        let number = info.number;
                        let result = crate::flag::me(&ME, &Cli, &main)
                            .and_then(|me| crate::pr::refresh(&Cli, &info, &main, &me, &state_dir))
                            .map_err(|e| format!("Could not refresh PR #{number}: {e:#}"));
                        let _ = tx.send(Msg::PrRefreshed { card, result });
                    });
                    None
                }
                // A failed write is ignored, as when the runtime logs.
                Job::LogFlag(entry) => {
                    let log = crate::flag::log::log_path(&paths.state_dir);
                    let _ = crate::flag::log::append(&log, &entry);
                    None
                }
                Job::LogActivity(entry) => {
                    let log = crate::activity::log_path(&paths.state_dir);
                    let _ = crate::flag::log::append(&log, &crate::activity::stamped(entry));
                    None
                }
                Job::Snapshot(req) => Some(take_snapshot(req)),
                Job::GoTo(pane) => crate::permission::go_to_window(&pane, &[])
                    .err()
                    .map(|e| Msg::EffectFailed(format!("Could not go to {pane}: {e:#}"))),
                Job::Trust(pane) => crate::agents::tmux::trust_folder(&pane)
                    .err()
                    .map(|e| Msg::EffectFailed(format!("Could not answer {pane}: {e:#}"))),
                Job::Close(pane) => crate::agents::tmux::kill_pane(&pane, &[])
                    .err()
                    .map(|e| Msg::EffectFailed(format!("Could not close {pane}: {e:#}"))),
                Job::SwitchModel(agent, model) => {
                    use crate::agents::tmux::{capture_pane, confirm_model_switch};
                    capture_pane(&agent.pane, &[])
                        .and_then(|before| {
                            conn.send_text(&agent, &format!("/model {model}"))?;
                            confirm_model_switch(&agent.pane, &before, &[])
                        })
                        .err()
                        .map(|e| {
                            Msg::EffectFailed(format!(
                                "Could not switch {} to {model}: {e:#}",
                                agent.pane
                            ))
                        })
                }
                Job::Handoff(from, to) => {
                    let said = match crate::agents::tmux::handoff_in(&from, to) {
                        Ok(worktree) => format!(
                            "Opened {}-{}{}",
                            from.window,
                            to.program(),
                            if worktree { " in a new worktree" } else { "" }
                        ),
                        Err(e) => {
                            format!("Could not open {} in {}: {e:#}", from.window, to.product())
                        }
                    };
                    Some(Msg::EffectFailed(said))
                }
                Job::SetPermissionMode(agent, mode) => {
                    crate::agents::tmux::set_permission_mode(&agent.pane, mode, &[])
                        .err()
                        .map(|e| {
                            Msg::EffectFailed(format!(
                                "Could not switch {} to {mode} mode: {e:#}",
                                agent.pane
                            ))
                        })
                }
                Job::Interrupt(pane) => crate::agents::tmux::press_escape(&pane, &[])
                    .err()
                    .map(|e| Msg::EffectFailed(format!("Could not stop {pane}: {e:#}"))),
                Job::PickMenu(pane, menu, choice) => {
                    crate::agents::tmux::pick_menu(&pane, &menu, choice)
                        .err()
                        .map(|e| Msg::MenuPickFailed {
                            pane,
                            error: format!("{e:#}"),
                        })
                }
                Job::Redraw(pane) => crate::agents::tmux::press_redraw(&pane, &[])
                    .err()
                    .map(|e| Msg::EffectFailed(format!("Could not redraw {pane}: {e:#}"))),
                Job::Conversation(session_id) => Some(Msg::Conversation {
                    said: crate::transcript::find(&session_id)
                        .ok_or_else(|| "No transcript found for this session".to_string())
                        .and_then(|p| {
                            crate::transcript::conversation(&p)
                                .map_err(|e| format!("Could not read {}: {e}", p.display()))
                        }),
                    session_id,
                }),
                Job::Capture(pane) => Some(Msg::PaneCaptured {
                    text: crate::agents::tmux::capture_styled(&pane)
                        .map_err(|e| format!("Could not read {pane}: {e:#}")),
                    pane,
                }),
                Job::Grep { checkout, ident } => Some(Msg::GrepDone {
                    result: git::grep_word(&checkout, &ident)
                        .map_err(|e| format!("Could not search for {ident}: {e:#}")),
                    ident,
                }),
            };
            if let Some(msg) = msg
                && tx.send(msg).is_err()
            {
                return due.and_then(|(state, _)| save(&state));
            }
        }
    });
    (jobs, worker)
}

/// Diff from `from` (or the branch base) to a fresh snapshot: the from
/// tree, the snapshot, and the files.
/// With a `base_ref` (a PR's base branch) the first round starts at its merge
/// base with HEAD instead of the default branch.
fn diff_since(
    c: &Checkout,
    from: Option<&str>,
    base_ref: Option<&str>,
) -> Result<(String, String, Vec<git::FileDiff>)> {
    let from = match (from, base_ref) {
        (Some(t), _) => t.to_string(),
        (None, Some(b)) => git::merge_base_tree(c, b)?,
        (None, None) => git::base_tree(c)?,
    };
    let to = git::snapshot_tree(c)?;
    let files = git::diff_trees(c, &from, &to)?;
    Ok((from, to, files))
}

/// Diff from the request's tree (or the branch base) to a fresh snapshot.
fn compute_review(req: ReviewRequest) -> Msg {
    let c = &req.checkout;
    match diff_since(c, req.from_tree.as_deref(), req.base_ref.as_deref()) {
        Ok((from_tree, to_tree, files)) => Msg::ReviewComputed {
            req,
            from_tree,
            to_tree,
            files,
            at: std::time::SystemTime::now(),
        },
        Err(e) => {
            let error = format!("Could not diff {}: {e:#}", crate::app::project_name(c));
            Msg::ReviewFailed { req, error }
        }
    }
}

/// The diff a quiz is about.
fn compute_quiz(checkout: Checkout, agent: AgentId, from_tree: Option<String>) -> Msg {
    match diff_since(&checkout, from_tree.as_deref(), None) {
        Ok((from_tree, to_tree, files)) => Msg::QuizDiff {
            checkout,
            agent,
            from_tree,
            to_tree,
            files,
            at: std::time::SystemTime::now(),
        },
        Err(e) => Msg::EffectFailed(format!(
            "Could not diff {}: {e:#}",
            crate::app::project_name(&checkout)
        )),
    }
}

/// How much of what the developer asked for a reviewer is given.
const REQUEST_TURNS: usize = 3;
const REQUEST_MAX: usize = 8000;

/// What a finished turn in peer mode changed, what it was for, and who can
/// review it.
fn read_peer_change(req: crate::peer::PeerRequest) -> Result<crate::peer::PeerChange, String> {
    use crate::peer::{MESSAGE_START, PeerChange, maker, pick_reviewer};
    use crate::transcript::{self, Said};
    let c = &req.checkout;
    let diff = || -> Result<_> {
        let (from, to, files) = diff_since(c, req.from_tree.as_deref(), None)?;
        let since = match &req.seen {
            Some(seen) => git::diff_trees(c, seen, &to)?,
            None => Vec::new(),
        };
        Ok((from, to, files, since))
    };
    let (from_tree, to_tree, files, since) =
        diff().map_err(|e| format!("Could not diff {}: {e:#}", crate::app::project_name(c)))?;
    let transcript = transcript::find(&req.session_id);
    let said = transcript
        .as_deref()
        .and_then(|p| transcript::conversation(p).ok())
        .unwrap_or_default();
    let asked: Vec<&str> = said
        .iter()
        .filter_map(|s| match s {
            Said::User(t) if !t.starts_with(MESSAGE_START) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let request = asked[asked.len().saturating_sub(REQUEST_TURNS)..].join("\n\n");
    let reply = said.iter().rev().find_map(|s| match s {
        Said::Claude(t) => Some(t.clone()),
        _ => None,
    });
    let model = (req.writer == crate::model::AgentKind::Pi)
        .then(|| transcript::pi_model(transcript.as_deref()?))
        .flatten();
    let reviewer = pick_reviewer(maker(req.writer, model.as_ref()), req.reviewer, |a| {
        crate::config::on_path(a.program())
    });
    Ok(PeerChange {
        from_tree,
        to_tree,
        files,
        since,
        // The end of it: what was asked last matters most.
        request: {
            let skip = request.chars().count().saturating_sub(REQUEST_MAX);
            request.chars().skip(skip).collect()
        },
        reply: reply.unwrap_or_default(),
        reviewer,
    })
}

/// Runs a project's check in its own folder, where what it needs is
/// installed, then looks whether the files have changed.
fn peer_check(job: crate::peer::CheckJob, timeout: Duration, children: &Children) -> Msg {
    let run = || -> Result<crate::peer::Checked> {
        let mut cmd = std::process::Command::new("sh");
        // One stream, so errors stay in place among the rest.
        cmd.arg("-c")
            .arg(format!("exec 2>&1\n{}", job.command))
            .current_dir(&job.checkout.0)
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        let (status, output, _) = crate::llm::run_child(cmd, "", timeout, children)?;
        // What sh says of a command it cannot find or run: nothing the
        // session wrote.
        if matches!(status.code(), Some(126 | 127)) {
            let why = output.lines().rev().find(|l| !l.trim().is_empty());
            anyhow::bail!("{}", why.unwrap_or("command not found"));
        }
        Ok(crate::peer::Checked {
            passed: status.success(),
            output,
        })
    };
    let result = run().map_err(|e| format!("{e:#}"));
    let moved = git::snapshot_tree(&job.checkout).is_ok_and(|now| now != job.tree);
    Msg::PeerChecked { job, result, moved }
}

/// Runs a peer review in a copy of the change under `copies`, away from the
/// files the session writes, then looks whether those have changed.
fn peer_review(llm: &dyn Llm, copies: &Path, job: crate::peer::PeerJob) -> Msg {
    let review = || -> Result<String> {
        std::fs::create_dir_all(copies)
            .with_context(|| format!("creating {}", copies.display()))?;
        // Only the user can open a temporary folder.
        let tmp = tempfile::tempdir_in(copies).context("making a folder for the copy")?;
        let dir = tmp.path().canonicalize().context("finding the copy")?;
        git::copy_tree(&job.checkout, &job.tree, &dir)?;
        let answer = llm.run(&crate::llm::LlmJob {
            card: job.id,
            kind: crate::llm::JobKind::Peer {
                reviewer: job.reviewer,
            },
            cwd: dir.clone(),
            prompt: job.prompt.clone(),
        })?;
        // Paths are from the checkout's root, whatever the reviewer gave.
        Ok(answer.replace(&format!("{}/", dir.display()), ""))
    };
    let result = review().map_err(|e| format!("{e:#}"));
    let moved = git::snapshot_tree(&job.checkout).is_ok_and(|now| now != job.tree);
    Msg::PeerReviewed {
        id: job.id,
        checkout: job.checkout,
        result,
        moved,
    }
}

/// The lines around a quiz question's `code_ref`, from the quiz's tree.
fn read_code(req: CodeRequest) -> Msg {
    // The model may give a path from the checkout root, or an absolute one in it.
    let path = req
        .path
        .strip_prefix(&req.checkout.0)
        .unwrap_or(&req.path)
        .to_path_buf();
    let result = match git::file_at(&req.checkout, &req.tree, &path) {
        Ok(Some(text)) => Ok(snippet(&path, &text, req.line, req.end)),
        Ok(None) => Err(format!("{} is not in the change", path.display())),
        Err(e) => Err(format!("Could not read {}: {e:#}", path.display())),
    };
    Msg::CodeRead {
        card: req.card,
        question: req.question,
        result,
    }
}

/// Finds the checkouts of the request's cwd and of the file it edits, and
/// reads the file and, in step mode, Claude's description of the edit.
fn load_edit(req: PreToolReq, config: &Config, checkouts: &mut Checkouts) -> PendingEdit {
    let cwd = Path::new(&req.cwd);
    let checkout = checkouts.of(cwd);
    let path = cwd.join(edited_file(&req.tool_input).unwrap_or(""));
    let file_checkout = file_dir(&path).and_then(|d| checkouts.of(&d));
    let current = read_file(&path);
    let step = |c: &Option<Checkout>| c.as_ref().is_some_and(|c| config.mode_for(c) == Mode::Step);
    let step = step(&checkout) || step(&file_checkout);
    let description = step
        .then(|| description_before(Path::new(&req.transcript_path), &req.tool_use_id))
        .flatten();
    let preview = match &current {
        Ok(text) => apply_edit(&req.tool_name, &req.tool_input, text.as_deref()),
        Err(why) => unreadable(apply_edit(&req.tool_name, &req.tool_input, None), why),
    };
    PendingEdit {
        preview,
        session_id: req.session_id,
        checkout,
        file_checkout,
        tool_name: req.tool_name,
        tool_input: req.tool_input,
        path,
        description,
        at: std::time::SystemTime::now(),
    }
}

/// The text of the file an edit is about: `None` when it does not exist
/// yet, an error saying why when it is not a regular UTF-8 file of at most
/// `READ_MAX` bytes. Opened without blocking, so a FIFO cannot hold the
/// loader, and checked on the open file, so it cannot be swapped between.
fn read_file(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path);
    let file = match file {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not read: {e}")),
    };
    let meta = file
        .metadata()
        .map_err(|e| format!("could not read: {e}"))?;
    if !meta.is_file() {
        return Err("could not read: not a regular file".into());
    }
    if meta.len() > READ_MAX {
        return Err("could not read: too large".into());
    }
    let mut bytes = Vec::new();
    file.take(READ_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("could not read: {e}"))?;
    if bytes.len() as u64 > READ_MAX {
        return Err("could not read: too large".into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| "could not read: not UTF-8".into())
}

/// `preview`, worked out as if the file were new, shown unplaced with `why`.
fn unreadable(preview: crate::edit::EditPreview, why: &str) -> crate::edit::EditPreview {
    use crate::edit::EditPreview;
    let (old, new) = match preview {
        EditPreview::Placed { after, .. } => (String::new(), after),
        EditPreview::Unplaced { old, new, .. } => (old, new),
    };
    EditPreview::Unplaced {
        old,
        new,
        why: why.to_string(),
    }
}

/// Finds the checkout a finished tool worked in: its file's for an edit,
/// for Bash the directory a leading `cd` goes to, else the cwd's.
fn load_post(req: PostToolReq, checkouts: &mut Checkouts) -> Msg {
    let cwd = Path::new(&req.cwd);
    let moved_to = req
        .tool_input
        .get("command")
        .and_then(serde_json::Value::as_str)
        .and_then(|c| leading_cd(cwd, c));
    let file = edited_file(&req.tool_input).map(|f| cwd.join(f));
    // The file with every link resolved; a file not there yet is its
    // resolved parent plus its name.
    let edited = file.as_ref().and_then(|f| {
        f.canonicalize()
            .ok()
            .or_else(|| Some(f.parent()?.canonicalize().ok()?.join(f.file_name()?)))
    });
    let checkout = file
        .and_then(|f| file_dir(&f))
        .and_then(|d| checkouts.of(&d))
        .or_else(|| moved_to.and_then(|d| checkouts.of(&d)))
        .or_else(|| checkouts.of(cwd));
    Msg::PostTool {
        session_id: req.session_id,
        checkout,
        tool_name: req.tool_name,
        tool_input: req.tool_input,
        edited,
    }
}

/// `path` with a leading `~` as the home directory.
fn expand_home(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// The folders beside the last part of `typed` whose names start with it,
/// and whether `typed` is itself a folder. Hidden ones only when asked for
/// with a dot.
/// Watches a new session's pane on a thread of its own, since it can take
/// seconds, and says if Claude Code asks whether to trust `dir`.
fn watch_trust(pane: String, dir: PathBuf, tx: UnboundedSender<Msg>) {
    std::thread::spawn(move || {
        let msg = match crate::agents::tmux::waits_for_trust(&pane) {
            Ok(true) => Msg::TrustAsked { pane, dir },
            Ok(false) => return,
            Err(e) => Msg::EffectFailed(format!("Could not watch {pane} start: {e:#}")),
        };
        let _ = tx.send(msg);
    });
}

/// The git repos in `root`, relative to it: `root` itself if it is one
/// (as `""`), and the folders up to two levels down holding a `.git`,
/// without looking inside a repo. Hidden folders and the usual build and
/// dependency folders are passed over.
pub(crate) fn find_repos(root: &Path) -> Vec<PathBuf> {
    const SKIP: [&str; 3] = ["node_modules", "target", "vendor"];
    fn is_repo(dir: &Path) -> bool {
        dir.join(".git").exists()
    }
    fn walk(root: &Path, rel: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(root.join(rel))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.') && !SKIP.contains(&n.as_str()))
            .map(|n| rel.join(n))
            .collect();
        dirs.sort();
        for dir in dirs {
            if is_repo(&root.join(&dir)) {
                out.push(dir);
            } else if depth > 1 {
                walk(root, &dir, depth - 1, out);
            }
        }
    }
    let mut repos = Vec::new();
    if is_repo(root) {
        repos.push(PathBuf::new());
    }
    walk(root, Path::new(""), 2, &mut repos);
    repos
}

fn list_dirs(typed: String, base: &Path) -> DirListing {
    use crate::new_session::resolve;
    const MOST: usize = 200;
    let cut = typed.rfind('/').map_or(0, |i| i + 1);
    let (parent, start) = typed.split_at(cut);
    let mut names: Vec<String> = std::fs::read_dir(expand_home(&resolve(parent, base)))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(start) && (start.starts_with('.') || !n.starts_with('.')))
        .collect();
    names.sort();
    names.truncate(MOST);
    let exists = !typed.trim().is_empty() && expand_home(&resolve(typed.trim(), base)).is_dir();
    DirListing {
        typed,
        names,
        exists,
    }
}

/// The directory `command` starts by changing to (`cd dir && ...`), from
/// `cwd`; `~` is the home directory.
fn leading_cd(cwd: &Path, command: &str) -> Option<PathBuf> {
    let rest = command.trim_start().strip_prefix("cd ")?.trim_start();
    let dir = match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split(q).next()?,
        _ => rest.split([' ', ';', '&', '|', '\n']).next()?,
    };
    let dir = match dir.strip_prefix('~') {
        Some(tail) => PathBuf::from(std::env::var_os("HOME")?).join(tail.trim_start_matches('/')),
        None => PathBuf::from(dir),
    };
    (!dir.as_os_str().is_empty()).then(|| cwd.join(dir))
}

/// A fresh snapshot of the checkout, and its diff from `req.from`.
fn take_snapshot(req: SnapshotRequest) -> Msg {
    let c = &req.checkout;
    let result = (|| {
        let tree = git::snapshot_tree(c)?;
        let guard = git::git_guard(c)?;
        let mut files = Vec::new();
        let mut git_changes = Vec::new();
        if req.command.is_some() {
            if let Some(from) = &req.from {
                files = git::diff_trees(c, from, &tree)?;
                // The edited file is explained only if it holds what was approved.
                if let Some((path, approved)) = &req.approved {
                    let text = git::file_at(c, &tree, path)?;
                    if text.as_deref() == Some(approved.as_str()) {
                        files = crate::shell::without_path(files, path);
                    }
                }
            }
            if let Some(before) = &req.from_guard {
                git_changes = crate::shell::guard_changes(before, &guard);
            }
        }
        anyhow::Ok(Taken {
            tree,
            files,
            guard,
            git_changes,
        })
    })()
    .map_err(|e| format!("Could not snapshot {}: {e:#}", crate::app::project_name(c)));
    Msg::Snapshot {
        req,
        result,
        at: std::time::SystemTime::now(),
    }
}

/// The real directory holding `path`: links resolved, and for a file not
/// there yet, its nearest existing ancestor.
fn file_dir(path: &Path) -> Option<PathBuf> {
    if let Ok(real) = path.canonicalize() {
        return if real.is_dir() {
            Some(real)
        } else {
            real.parent().map(Path::to_path_buf)
        };
    }
    path.ancestors()
        .skip(1)
        .find_map(|a| a.canonicalize().ok().filter(|r| r.is_dir()))
}

fn spawn_agent_poll(tx: UnboundedSender<Msg>, conn: Arc<dyn AgentConn>) {
    tokio::spawn(async move {
        loop {
            let conn = conn.clone();
            // A failed poll keeps the last known list; the next poll retries.
            let msg = match tokio::task::spawn_blocking(move || conn.list()).await {
                Ok(Ok(agents)) => Msg::Agents(agents),
                Ok(Err(e)) => Msg::AgentsFailed(format!("{e:#}")),
                Err(e) => Msg::AgentsFailed(e.to_string()),
            };
            if tx.send(msg).is_err() {
                return;
            }
            tokio::time::sleep(AGENT_POLL).await;
        }
    });
}

/// crossterm's `read` blocks, so it gets its own thread.
fn spawn_key_reader(tx: UnboundedSender<Msg>) {
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            let msg = match ev {
                Event::Key(key) => Msg::Key(key, std::time::Instant::now()),
                Event::FocusGained => Msg::Focus(true, std::time::Instant::now()),
                Event::FocusLost => Msg::Focus(false, std::time::Instant::now()),
                Event::Paste(text) => Msg::Paste(text, std::time::Instant::now()),
                Event::Mouse(m) => match m.kind {
                    event::MouseEventKind::ScrollUp => Msg::Wheel { up: true },
                    event::MouseEventKind::ScrollDown => Msg::Wheel { up: false },
                    event::MouseEventKind::Down(event::MouseButton::Left) => Msg::Mouse {
                        kind: MouseKind::Down,
                        col: m.column,
                        row: m.row,
                        at: std::time::Instant::now(),
                    },
                    event::MouseEventKind::Drag(event::MouseButton::Left) => Msg::Mouse {
                        kind: MouseKind::Drag,
                        col: m.column,
                        row: m.row,
                        at: std::time::Instant::now(),
                    },
                    event::MouseEventKind::Up(event::MouseButton::Left) => Msg::Mouse {
                        kind: MouseKind::Up,
                        col: m.column,
                        row: m.row,
                        at: std::time::Instant::now(),
                    },
                    _ => continue,
                },
                // A tick redraws, which picks up the new size.
                Event::Resize(..) => Msg::Tick(std::time::Instant::now()),
            };
            if tx.send(msg).is_err() {
                return;
            }
        }
    });
}

/// How often the activity log loses its old lines while aq runs.
const ACTIVITY_LOG_PRUNE: Duration = Duration::from_secs(60 * 60);

/// Removes the activity log's lines older than `KEEP_DAYS`, now and every
/// `ACTIVITY_LOG_PRUNE`. A failure is ignored: the log is only for reading.
fn spawn_activity_log_pruner(log: PathBuf) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(ACTIVITY_LOG_PRUNE);
        loop {
            every.tick().await;
            let log = log.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let days = crate::activity::KEEP_DAYS.load(Ordering::Relaxed);
                let cutoff = now.saturating_sub(u64::from(days) * 24 * 60 * 60);
                crate::flag::log::prune(&log, cutoff)
            })
            .await;
        }
    });
}

fn spawn_ticker(tx: UnboundedSender<Msg>) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(TICK);
        loop {
            every.tick().await;
            if tx.send(Msg::Tick(std::time::Instant::now())).is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_review_reads_a_copy_and_says_whether_the_files_moved_on() {
        /// Notes the copy it was given, tries to spoil it, and edits the
        /// checkout as a session would when `edit` is set.
        struct Reviewer {
            repo: PathBuf,
            edit: bool,
        }
        impl Llm for Reviewer {
            fn run(&self, job: &crate::llm::LlmJob) -> Result<String> {
                assert_ne!(job.cwd, self.repo);
                let read = std::fs::read_to_string(job.cwd.join("a.txt"))?;
                std::fs::write(job.cwd.join("a.txt"), "spoilt")?;
                if self.edit {
                    std::fs::write(self.repo.join("a.txt"), "newer\n")?;
                }
                Ok(format!("{}/a.txt: {read}", job.cwd.display()))
            }
        }
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        let checkout = Checkout::new(repo.path());
        let tree = crate::git::snapshot_tree(&checkout).unwrap();
        let copies = tempfile::tempdir().unwrap();
        let run = |edit: bool| {
            let job = crate::peer::PeerJob {
                id: 7,
                checkout: checkout.clone(),
                tree: tree.clone(),
                reviewer: crate::model::AgentKind::Codex,
                prompt: String::new(),
            };
            let llm = Reviewer {
                repo: checkout.0.clone(),
                edit,
            };
            match peer_review(&llm, copies.path(), job) {
                Msg::PeerReviewed { result, moved, .. } => (result, moved),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(run(false), (Ok("a.txt: one\n".into()), false));
        let real = std::fs::read_to_string(repo.path().join("a.txt")).unwrap();
        assert_eq!(real, "one\n", "the checkout is untouched");
        assert_eq!(run(true), (Ok("a.txt: one\n".into()), true));
        // The copies go with the review.
        assert_eq!(std::fs::read_dir(copies.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_check_runs_in_the_project_and_says_how_it_ended() {
        let repo = tempfile::tempdir().unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(repo.path())
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
        let checkout = Checkout::new(repo.path());
        let children = Arc::new(Children::default());
        let run = |command: &str, timeout: u64| {
            let job = crate::peer::CheckJob {
                id: 7,
                checkout: checkout.clone(),
                tree: crate::git::snapshot_tree(&checkout).unwrap(),
                command: command.into(),
            };
            match peer_check(job, Duration::from_secs(timeout), &children) {
                Msg::PeerChecked { result, moved, .. } => (result, moved),
                other => panic!("{other:?}"),
            }
        };
        let ended = |passed: bool, output: &str| {
            Ok(crate::peer::Checked {
                passed,
                output: output.into(),
            })
        };
        assert_eq!(run("cat a.txt", 20), (ended(true, "one\n"), false));
        // Both streams, in order, whatever the bytes.
        assert_eq!(
            run(r"echo a >&2; printf '\377\n'; exit 3", 20),
            (ended(false, "a\n\u{fffd}\n"), false)
        );
        assert_eq!(run("echo two > a.txt", 20), (ended(true, ""), true));
        let (result, _) = run("no-such-program-of-aq", 20);
        assert!(result.unwrap_err().contains("not found"));
        let (result, _) = run("sleep 30", 1);
        assert!(result.unwrap_err().contains("longer than 1 s"));

        // Stopping it kills what it started too.
        let stop = children.clone();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            while stop.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
            stop.kill_all();
        });
        let (result, _) = run("sleep 30 | cat", 20);
        assert_ne!(result, ended(true, ""));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn only_an_approval_as_the_latest_prompt_counts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let user = |text: &str| format!(r#"{{"type":"user","message":{{"content":"{text}"}}}}"#);
        let tool_result =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"x"}]}}"#;
        let write = |lines: &[&str]| std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        write(&[
            &user("Shall I merge?"),
            &user("Approved, carry on."),
            tool_result,
        ]);
        assert!(
            approved(path.to_str().unwrap()),
            "a tool result is no prompt"
        );
        write(&[&user("Approved, carry on."), &user("wait, not yet")]);
        assert!(!approved(path.to_str().unwrap()));
        assert!(!approved("/no/such/transcript.jsonl"));
    }
    #[test]
    fn repos_are_found_two_levels_down_without_looking_inside_one() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for repo in [
            "api",
            "tools/cli",
            "api/inner",
            ".hidden/x",
            "node_modules/y",
        ] {
            std::fs::create_dir_all(root.join(repo).join(".git")).unwrap();
        }
        // A worktree or submodule has a .git file.
        std::fs::create_dir_all(root.join("web")).unwrap();
        std::fs::write(root.join("web/.git"), "gitdir: elsewhere").unwrap();
        std::fs::create_dir_all(root.join("a/b/c/.git")).unwrap();
        assert_eq!(
            super::find_repos(root),
            [PathBuf::from("api"), "tools/cli".into(), "web".into()]
        );
        std::fs::create_dir(root.join(".git")).unwrap();
        assert_eq!(
            super::find_repos(root)[0],
            PathBuf::new(),
            "the folder itself"
        );
    }

    #[test]
    fn folders_are_listed_by_the_start_of_their_name() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("api");
        for d in ["api", "web", "worker", ".cache", "web/src"] {
            std::fs::create_dir_all(tmp.path().join(d)).unwrap();
        }
        std::fs::write(tmp.path().join("wfile"), "").unwrap();
        let root = format!("{}/", tmp.path().display());
        let l = list_dirs(root.clone(), &base);
        assert_eq!(
            l.names,
            ["api", "web", "worker"],
            "no files, nothing hidden"
        );
        assert!(l.exists);
        let l = list_dirs(format!("{root}w"), &base);
        assert_eq!(
            (l.names.as_slice(), l.exists),
            (&["web".to_string(), "worker".into()][..], false)
        );
        assert_eq!(list_dirs(format!("{root}."), &base).names, [".cache"]);
        // A bare name is looked for inside the project; `..` leaves it.
        assert_eq!(list_dirs("../web/".into(), &base).names, ["src"]);
        let l = list_dirs("new".into(), &base);
        assert!(l.names.is_empty() && !l.exists);
        assert_eq!(expand_home(Path::new("/x/~")), Path::new("/x/~"));
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(expand_home(Path::new("~/a")), home.join("a"));
        assert_eq!(expand_home(Path::new("~")), home.join(""));
    }

    /// Workers whose threads never take anything: a wedged effect worker
    /// and loader. The receivers are returned so the channels stay open.
    fn wedged() -> (
        Workers,
        std::sync::mpsc::Receiver<Job>,
        std::sync::mpsc::Receiver<Load>,
    ) {
        let (jobs, job_rx) = std::sync::mpsc::channel();
        let (loads, load_rx) = std::sync::mpsc::channel();
        (
            Workers {
                jobs,
                loads,
                screen: Default::default(),
            },
            job_rx,
            load_rx,
        )
    }

    /// A hook request as the socket hands it over, and the hook's end.
    fn ipc_event(req_id: u64, req: HookRequest) -> (ipc::IpcEvent, oneshot::Receiver<HookReply>) {
        let (reply, hook) = oneshot::channel();
        (ipc::IpcEvent { req_id, req, reply }, hook)
    }

    fn pre_tool_req(cwd: &str, file: &str) -> HookRequest {
        HookRequest::PreTool {
            session_id: "s1".into(),
            transcript_path: String::new(),
            cwd: cwd.into(),
            tool_name: "Write".into(),
            tool_use_id: "t1".into(),
            tool_input: serde_json::json!({"file_path": file, "content": "x"}),
            pane: None,
        }
    }

    #[test]
    fn hook_gone_while_loading_keeps_the_decision_for_the_retry() {
        use crate::step::tests::{input, pending};
        use crossterm::event::{KeyCode, KeyEvent};
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/a".into()), Mode::Step);
        let (workers, _jobs, _loads) = wedged();
        let mut waiting = HashMap::new();
        let mut loading = Loading::from([(1, true)]);
        let (reply, hook) = oneshot::channel();
        waiting.insert(1, reply);
        // The hook leaves while the worker reads its file.
        drop(hook);
        let t = std::time::Instant::now();
        on_msg(&mut app, Msg::Tick(t), &workers, &mut waiting, &mut loading).unwrap();
        assert!(
            waiting.contains_key(&1),
            "not reported before its card exists"
        );
        let edit = pending("s1", "/a", input());
        let msg = Msg::PreTool {
            req_id: 1,
            edit: edit.clone(),
            at: t,
        };
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert!(waiting.is_empty() && loading.is_empty());
        let y = KeyEvent::from(KeyCode::Char('y'));
        let later = t + Duration::from_secs(1);
        assert!(
            app.update(Msg::Key(y, later)).is_empty(),
            "nobody to answer"
        );
        assert_eq!(
            app.update(Msg::PreTool {
                req_id: 2,
                edit,
                at: later
            }),
            [Effect::Reply {
                req_id: 2,
                decision: HookReply::Allow
            }]
        );
    }

    #[test]
    fn a_tell_whose_sender_gave_up_is_not_delivered() {
        use crate::app::tests::agent;
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.agents = vec![
            agent("%1", 1, "api", "/w/api", true),
            agent("%2", 2, "web", "/w/web", true),
        ];
        let (workers, _jobs, _loads) = wedged();
        let mut waiting = HashMap::new();
        let mut loading = Loading::new();
        let (reply, hook) = oneshot::channel();
        waiting.insert(1, reply);
        // `aq tell` stops waiting while aq looks up the sender.
        drop(hook);
        let msg = Msg::Ipc {
            req_id: 1,
            req: HookRequest::Tell {
                pane: Some("%1".into()),
                to: "web".into(),
                text: "hi".into(),
            },
            checkout: None,
            at: std::time::SystemTime::now(),
            now: std::time::Instant::now(),
        };
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert!(waiting.is_empty());
        assert!(app.queue.is_empty(), "no card for a tell nobody waits on");
    }

    #[test]
    fn edit_outside_step_mode_is_answered_while_the_workers_are_wedged() {
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/w/step".into()), Mode::Step);
        let (workers, _jobs, _loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, mut hook) = ipc_event(1, pre_tool_req("/w/other", "/w/other/a.rs"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert_eq!(hook.try_recv(), Ok(HookReply::NoDecision));
        assert!(waiting.is_empty() && loading.is_empty());
        // No step-mode checkout at all: the same, and nothing is read.
        app.config = Config {
            default_mode: crate::model::Mode::Review,
            ..Config::default()
        };
        let (ev, mut hook) = ipc_event(2, pre_tool_req("/w/step", "/w/step/a.rs"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert_eq!(hook.try_recv(), Ok(HookReply::NoDecision));
    }

    #[test]
    fn edit_into_a_step_checkout_waits_for_its_card() {
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/w/step".into()), Mode::Step);
        let (workers, _jobs, loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        // From another checkout, into the step one.
        let (ev, mut hook) = ipc_event(1, pre_tool_req("/w/other", "/w/step/src/a.rs"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert!(hook.try_recv().is_err(), "no answer yet");
        assert!(waiting.contains_key(&1) && loading.contains_key(&1));
        assert!(matches!(loads.try_recv(), Ok(Load::Edit { req_id: 1, .. })));
    }

    #[test]
    fn step_edit_loads_while_the_effect_worker_is_wedged() {
        let dir = tempfile::tempdir().unwrap();
        git_init(dir.path());
        let checkout = Checkout::new(dir.path());
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&checkout, Mode::Step);
        let (tx, mut rx) = unbounded_channel();
        let (jobs, _wedged) = std::sync::mpsc::channel();
        let workers = Workers {
            jobs,
            loads: spawn_loader(tx),
            screen: Default::default(),
        };
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let cwd = checkout.0.display().to_string();
        let file = checkout.0.join("a.rs").display().to_string();
        let (ev, _hook) = ipc_event(1, pre_tool_req(&cwd, &file));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let start = std::time::Instant::now();
        let msg = loop {
            match rx.try_recv() {
                Ok(msg) => break msg,
                Err(_) if start.elapsed() > Duration::from_secs(5) => panic!("no card loaded"),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        assert!(matches!(msg, Msg::PreTool { req_id: 1, .. }), "{msg:?}");
    }

    fn bash_req(cwd: &str, command: &str) -> HookRequest {
        HookRequest::PreTool {
            session_id: "s1".into(),
            transcript_path: String::new(),
            cwd: cwd.into(),
            tool_name: "Bash".into(),
            tool_use_id: "t1".into(),
            tool_input: serde_json::json!({ "command": command }),
            pane: None,
        }
    }

    fn flag_msg(req_id: u64, decision: crate::flag::rules::Decision) -> Msg {
        Msg::Flag {
            req_id,
            req: bash_req("/w/step", "git push"),
            checkout: None,
            verdict: crate::flag::Verdict {
                actions: Vec::new(),
                decision,
                facts: Vec::new(),
                conflicts: Vec::new(),
                me: None,
            },
            at: std::time::SystemTime::now(),
        }
    }

    #[test]
    fn a_bash_candidate_never_takes_the_step_path() {
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/w/step".into()), Mode::Step);
        let (workers, _jobs, loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, mut hook) = ipc_event(1, bash_req("/w/step", "git push origin main"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert!(hook.try_recv().is_err(), "no answer yet");
        assert!(waiting.contains_key(&1) && loading.contains_key(&1));
        match loads.try_recv() {
            Ok(Load::Flag {
                req_id: 1, actions, ..
            }) => assert_eq!(actions.len(), 1),
            Ok(Load::Edit { .. }) => panic!("took the step path"),
            _ => panic!("nothing handed over for the flag"),
        }
    }

    #[test]
    fn a_flag_tool_call_with_no_candidate_is_answered_at_once() {
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/w/step".into()), Mode::Step);
        let (workers, _jobs, loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, mut hook) = ipc_event(1, bash_req("/w/step", "echo 'git push'"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert_eq!(hook.try_recv(), Ok(HookReply::NoDecision));
        assert!(waiting.is_empty() && loading.is_empty());
        assert!(loads.try_recv().is_err());
    }

    #[test]
    fn a_cleared_flag_gets_no_decision() {
        use crate::flag::rules::Decision;
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        let (workers, _jobs, _loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, mut hook) = ipc_event(1, bash_req("/w", "git push origin fix"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let msg = flag_msg(1, Decision::Cleared);
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert_eq!(hook.try_recv(), Ok(HookReply::NoDecision));
        assert!(waiting.is_empty() && loading.is_empty());
    }

    #[test]
    fn waiting_flag_hooks_are_let_go_unanswered_when_aq_stops() {
        use crate::flag::FlagKind;
        use crate::flag::rules::Decision;
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        let (workers, _jobs, _loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        // One still being checked, one checked and flagged.
        let (ev, mut checking) = ipc_event(1, bash_req("/w", "git push origin fix"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let (ev, mut flagged) = ipc_event(2, bash_req("/w", "git push --force"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let force = Decision::Flagged {
            kind: FlagKind::HighStakes,
            label: "FORCE PUSH",
        };
        on_msg(
            &mut app,
            flag_msg(2, force),
            &workers,
            &mut waiting,
            &mut loading,
        )
        .unwrap();
        assert!(flagged.try_recv().is_err(), "held");
        abandon_hooks(&app, &mut waiting, &loading);
        // The hook then refuses with `FLAG_WAITING_REASON`.
        let closed = Err(oneshot::error::TryRecvError::Closed);
        assert_eq!(checking.try_recv(), closed);
        assert_eq!(flagged.try_recv(), closed);
    }

    #[test]
    fn a_held_flag_leaves_loading_and_is_let_go_unanswered_when_aq_stops() {
        use crate::flag::FlagKind;
        use crate::flag::rules::Decision;
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        let (workers, _jobs, _loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, mut flagged) = ipc_event(1, bash_req("/w", "gh pr merge 5"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let (ev, mut grey) = ipc_event(2, bash_req("/w", "git push origin fix"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let someone = Decision::Flagged {
            kind: FlagKind::SomeoneElse,
            label: "SOMEONE ELSE",
        };
        on_msg(
            &mut app,
            flag_msg(1, someone),
            &workers,
            &mut waiting,
            &mut loading,
        )
        .unwrap();
        on_msg(
            &mut app,
            flag_msg(2, Decision::Grey),
            &workers,
            &mut waiting,
            &mut loading,
        )
        .unwrap();
        // The held card is the record now; the grey call waits for Haiku.
        assert!(!loading.contains_key(&1) && loading.contains_key(&2));
        assert!(app.holds_flag(1) && app.holds_flag(2));
        let card = app.pending_flags.keys().copied().next().unwrap();
        let msg = Msg::Llm(crate::llm::LlmEvent {
            card,
            kind: crate::llm::JobKind::Flag { session_id: None },
            result: Err("took longer than 30 s".into()),
        });
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert!(loading.is_empty() && app.holds_flag(2));
        assert!(
            flagged.try_recv().is_err() && grey.try_recv().is_err(),
            "held"
        );
        abandon_hooks(&app, &mut waiting, &loading);
        let closed = Err(oneshot::error::TryRecvError::Closed);
        assert_eq!(flagged.try_recv(), closed);
        assert_eq!(grey.try_recv(), closed);
    }

    #[test]
    fn a_held_flag_whose_hook_goes_is_reported() {
        use crate::flag::FlagKind;
        use crate::flag::rules::Decision;
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        let (workers, _jobs, _loads) = wedged();
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let (ev, hook) = ipc_event(1, bash_req("/w", "git push --force"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let force = Decision::Flagged {
            kind: FlagKind::HighStakes,
            label: "FORCE PUSH",
        };
        on_msg(
            &mut app,
            flag_msg(1, force),
            &workers,
            &mut waiting,
            &mut loading,
        )
        .unwrap();
        drop(hook);
        let msg = Msg::Tick(std::time::Instant::now());
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert!(waiting.is_empty());
        assert!(app.on_stale(), "the card says it was answered elsewhere");
    }

    #[test]
    fn a_dead_worker_is_fatal_and_permission_hooks_get_no_decision() {
        use crossterm::event::{KeyCode, KeyEvent};
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        app.config.set_mode(&Checkout("/w/step".into()), Mode::Step);
        let (workers, jobs, _loads) = wedged();
        drop(jobs);
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let ask = HookRequest::Permission {
            session_id: "s1".into(),
            cwd: "/w/api".into(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            pane: None,
        };
        let (ev, mut asked) = ipc_event(1, ask);
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        let (ev, mut edit) = ipc_event(2, pre_tool_req("/w/step", "/w/step/a.rs"));
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        // F3 saves the config, which needs the worker.
        let f3 = KeyEvent::from(KeyCode::F(3));
        let msg = Msg::Key(f3, std::time::Instant::now());
        assert_eq!(
            on_msg(&mut app, msg, &workers, &mut waiting, &mut loading),
            Err(WorkerGone)
        );
        abandon_hooks(&app, &mut waiting, &loading);
        assert_eq!(asked.try_recv(), Ok(HookReply::NoDecision));
        // The step-mode edit's hook is let go unanswered, so it refuses.
        assert_eq!(edit.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        assert!(waiting.is_empty());
    }

    #[test]
    fn permission_from_a_subfolder_gets_its_checkout() {
        let dir = tempfile::tempdir().unwrap();
        git_init(dir.path());
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let mut app = App::new(
            Config {
                default_mode: crate::model::Mode::Review,
                ..Config::default()
            },
            crate::theme::builtin_themes(),
        );
        let (tx, mut rx) = unbounded_channel();
        let (jobs, _wedged) = std::sync::mpsc::channel();
        let workers = Workers {
            jobs,
            loads: spawn_loader(tx),
            screen: Default::default(),
        };
        let (mut waiting, mut loading) = (Waiting::new(), Loading::new());
        let ask = HookRequest::Permission {
            session_id: "nobody".into(),
            cwd: dir.path().join("sub").display().to_string(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
            pane: None,
        };
        let (ev, _hook) = ipc_event(1, ask);
        on_ipc(&mut app, ev, &workers, &mut waiting, &mut loading).unwrap();
        assert!(loading.contains_key(&1));
        let start = std::time::Instant::now();
        let msg = loop {
            match rx.try_recv() {
                Ok(msg) => break msg,
                Err(_) if start.elapsed() > Duration::from_secs(5) => panic!("no card"),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        on_msg(&mut app, msg, &workers, &mut waiting, &mut loading).unwrap();
        assert!(loading.is_empty());
        let card = app.queue.current().expect("a permission card");
        assert_eq!(card.checkout, Checkout::new(dir.path()));
    }

    #[test]
    fn checkout_lookups_are_kept_for_a_while() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = Checkouts::default();
        let t = std::time::Instant::now();
        assert_eq!(seen.of_at(dir.path(), t), None);
        git_init(dir.path());
        assert_eq!(
            seen.of_at(dir.path(), t + Duration::from_secs(1)),
            None,
            "cached"
        );
        let later = t + crate::agents::CHECKOUT_TTL;
        assert_eq!(
            seen.of_at(dir.path(), later),
            Some(Checkout::new(dir.path()))
        );
    }

    #[test]
    fn leading_cd_finds_where_a_command_works() {
        let cwd = Path::new("/w/here");
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let cases = [
            ("cd /w/aq && cargo test", Some(PathBuf::from("/w/aq"))),
            ("  cd sub; ls", Some(PathBuf::from("/w/here/sub"))),
            ("cd '/w/a b' && ls", Some(PathBuf::from("/w/a b"))),
            ("cd ~/nodo/aq && ls", Some(home.join("nodo/aq"))),
            ("ls && cd /w/aq", None),
            ("cargo test", None),
        ];
        for (command, want) in cases {
            assert_eq!(leading_cd(cwd, command), want, "{command}");
        }
    }

    #[test]
    fn may_be_step_sees_links_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        let mut config = Config {
            default_mode: crate::model::Mode::Review,
            ..Config::default()
        };
        config.set_mode(&Checkout(real.clone()), Mode::Step);
        let input = |f: &Path| serde_json::json!({"file_path": f});
        let other = tempfile::tempdir().unwrap();
        let link = other.path().join("l");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let elsewhere = other.path().display().to_string();
        assert!(may_be_step(
            &config,
            &elsewhere,
            &input(&link.join("new/a.rs"))
        ));
        assert!(may_be_step(
            &config,
            &link.display().to_string(),
            &input(Path::new("b.rs"))
        ));
        assert!(!may_be_step(
            &config,
            &elsewhere,
            &input(&other.path().join("c.rs"))
        ));
        config.set_mode(&Checkout(real), Mode::Review);
        assert!(!may_be_step(
            &config,
            &elsewhere,
            &input(&link.join("a.rs"))
        ));
    }

    fn git_init(dir: &Path) {
        let out = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success());
    }

    #[test]
    fn file_dir_resolves_new_files_to_an_existing_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap();
        std::fs::write(real.join("a.rs"), "").unwrap();
        assert_eq!(file_dir(&real.join("a.rs")), Some(real.clone()));
        assert_eq!(file_dir(&real.join("new/deeper/b.rs")), Some(real.clone()));
        let other = tempfile::tempdir().unwrap();
        let link = other.path().join("l.rs");
        std::os::unix::fs::symlink(real.join("a.rs"), &link).unwrap();
        assert_eq!(file_dir(&link), Some(real));
    }

    #[test]
    fn load_edit_reads_file_and_description_in_step_mode() {
        let dir = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success());
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/a.rs"), "one\ntwo\n").unwrap();
        let transcript = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/transcript.jsonl"
        );
        let req = || PreToolReq {
            session_id: "s1".into(),
            transcript_path: transcript.into(),
            cwd: dir.path().join("src").display().to_string(),
            tool_name: "Edit".into(),
            tool_use_id: "toolu_edit".into(),
            tool_input: serde_json::json!({"file_path": "a.rs", "old_string": "two", "new_string": "2"}),
        };
        let checkout = Checkout::new(dir.path());
        let mut config = Config {
            default_mode: crate::model::Mode::Review,
            ..Config::default()
        };
        let e = load_edit(req(), &config, &mut Checkouts::default());
        assert_eq!(e.checkout.as_ref(), Some(&checkout));
        assert_eq!(e.path, dir.path().join("src/a.rs"));
        assert!(matches!(e.preview, crate::edit::EditPreview::Placed { .. }));
        assert_eq!(e.description, None, "not read outside step mode");
        config.set_mode(&checkout, Mode::Step);
        let e = load_edit(req(), &config, &mut Checkouts::default());
        assert!(e.description.unwrap().starts_with("Return 429"));
    }

    /// `load_edit` of a Write to `path`, on a thread so a read that blocks
    /// fails the test instead of hanging it.
    fn load_write(path: &Path) -> crate::edit::EditPreview {
        let req = PreToolReq {
            session_id: "s1".into(),
            transcript_path: String::new(),
            cwd: "/".into(),
            tool_name: "Write".into(),
            tool_use_id: "t1".into(),
            tool_input: serde_json::json!({"file_path": path, "content": "new\n"}),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(
                load_edit(
                    req,
                    &Config {
                        default_mode: crate::model::Mode::Review,
                        ..Config::default()
                    },
                    &mut Checkouts::default(),
                )
                .preview,
            );
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("reading the file blocked")
    }

    fn why(p: crate::edit::EditPreview) -> String {
        match p {
            crate::edit::EditPreview::Unplaced { why, new, .. } => {
                assert_eq!(new, "new\n", "the edit is still shown");
                why
            }
            p => panic!("expected an unplaced edit, got {p:?}"),
        }
    }

    #[test]
    fn load_edit_reads_only_small_regular_utf8_files() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a valid C string and mode.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        assert_eq!(why(load_write(&fifo)), "could not read: not a regular file");
        assert_eq!(
            why(load_write(dir.path())),
            "could not read: not a regular file"
        );
        let big = dir.path().join("big");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(READ_MAX + 1)
            .unwrap();
        assert_eq!(why(load_write(&big)), "could not read: too large");
        let bin = dir.path().join("bin");
        std::fs::write(&bin, [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(why(load_write(&bin)), "could not read: not UTF-8");
        // A link to a small text file is read through.
        let text = dir.path().join("t.txt");
        std::fs::write(&text, "old\n").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&text, &link).unwrap();
        match load_write(&link) {
            crate::edit::EditPreview::Placed { before, .. } => assert_eq!(before, "old\n"),
            p => panic!("{p:?}"),
        }
        // A file not there yet is a new file.
        match load_write(&dir.path().join("none")) {
            crate::edit::EditPreview::Placed { before, .. } => assert_eq!(before, ""),
            p => panic!("{p:?}"),
        }
    }

    #[test]
    fn snapshot_after_a_command_diffs_from_the_last_tree() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        let checkout = Checkout::new(dir.path());
        let agent = AgentId {
            pane: "%1".into(),
            pid: 1,
        };
        let snap = |from: Option<&Taken>, command: bool, approved: Option<(&str, &str)>| {
            let Msg::Snapshot { result, .. } = take_snapshot(SnapshotRequest {
                checkout: checkout.clone(),
                from: from.map(|t| t.tree.clone()),
                from_guard: from.map(|t| t.guard.clone()),
                command: command.then(|| ("echo".to_string(), agent.clone())),
                approved: approved.map(|(p, t)| (p.into(), t.to_string())),
            }) else {
                panic!("expected a snapshot");
            };
            result.unwrap()
        };
        let base = snap(None, false, None);
        assert!(base.files.is_empty());
        assert!(base.guard.contains_key("config"), "{:?}", base.guard);
        let t = snap(Some(&base), true, None);
        assert!(
            t.files.is_empty() && t.git_changes.is_empty(),
            "nothing changed"
        );
        std::fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "new\n").unwrap();
        assert_eq!(snap(Some(&base), true, None).files.len(), 2);
        // After an approved edit of a.txt only the unrelated b.txt is left.
        let t = snap(Some(&base), true, Some(("a.txt", "two\n")));
        assert_eq!(t.files.len(), 1);
        assert_eq!(t.files[0].new_path.as_deref(), Some(Path::new("b.txt")));
        // Not what was approved: the file stays on the card.
        let other = "something else\n";
        assert_eq!(
            snap(Some(&base), true, Some(("a.txt", other))).files.len(),
            2
        );
        // A planted hook is no file change, but is seen.
        std::fs::write(dir.path().join(".git/hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        let t = snap(Some(&base), true, None);
        assert_eq!(t.git_changes, ["hooks/pre-commit"]);
    }

    #[test]
    fn post_tool_finds_the_edited_files_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let out = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(dir.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success());
        let req = PostToolReq {
            session_id: "s1".into(),
            cwd: dir.path().display().to_string(),
            tool_name: "Bash".into(),
            tool_input: serde_json::json!({"command": "ls"}),
        };
        let Msg::PostTool { checkout, .. } = load_post(req, &mut Checkouts::default()) else {
            panic!("expected PostTool");
        };
        assert_eq!(checkout, Some(Checkout::new(dir.path())));
    }

    #[test]
    fn compute_review_diffs_base_to_working_tree() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-qm", "init"]);
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        let req = ReviewRequest {
            checkout: crate::model::Checkout::new(dir.path()),
            agent: AgentId {
                pane: "%1".into(),
                pid: 1,
            },
            from_tree: None,
            full_branch: false,
            card: None,
            base_ref: None,
        };
        let Msg::ReviewComputed { files, to_tree, .. } = compute_review(req) else {
            panic!("expected a diff");
        };
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].hunks[0].lines.len(), 2);
        assert_eq!(to_tree.len(), 40);
    }

    #[test]
    fn compute_review_with_a_base_ref_diffs_from_its_merge_base() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .env_remove("GIT_DIR")
                .env_remove("GIT_WORK_TREE")
                .env_remove("GIT_INDEX_FILE")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let commit = |name: &str| {
            std::fs::write(dir.path().join(name), "x\n").unwrap();
            git(&["add", "-A"]);
            git(&["commit", "-qm", name]);
        };
        git(&["init", "-q", "-b", "main"]);
        commit("init.txt");
        git(&["checkout", "-qb", "base2"]);
        commit("base2.txt");
        git(&["checkout", "-qb", "feat"]);
        commit("feat.txt");
        let diff_paths = |base_ref: Option<&str>| {
            let req = ReviewRequest {
                checkout: crate::model::Checkout::new(dir.path()),
                agent: AgentId {
                    pane: "%1".into(),
                    pid: 1,
                },
                from_tree: None,
                full_branch: false,
                card: None,
                base_ref: base_ref.map(str::to_string),
            };
            let Msg::ReviewComputed { files, .. } = compute_review(req) else {
                panic!("expected a diff");
            };
            files.len()
        };
        assert_eq!(diff_paths(Some("base2")), 1);
        assert_eq!(diff_paths(None), 2);
    }
}
