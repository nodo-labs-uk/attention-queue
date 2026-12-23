//! Logging in to an agent: `:login`, and a card when a session says it is
//! logged out. Every agent has a command that logs in outside a session,
//! so aq runs that in a window over itself. The sessions that asked then
//! restart on the new login. Pure: no I/O.

use std::time::{Duration, SystemTime};

use crossterm::event::{KeyCode, KeyEvent};

use crate::agents::tmux::shell_quote;
use crate::agents::{Agent, InputBox, input_row, is_rule};
use crate::app::{App, Effect};
use crate::model::{AgentId, AgentKind, Card, CardKind, Checkout};
use crate::persist::OpenSession;

/// What a session is told once you are logged in, if its last turn failed.
pub const CARRY_ON: &str = "I have logged in again. Carry on with my last message.";

/// How long a restarted session's screen may still show the old error.
const SETTLE: Duration = Duration::from_secs(10);

/// The longest text of an ask, in characters.
const TEXT_MAX: usize = 160;

/// A session's screen asking you to log in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginAsk {
    /// What the agent says, on one line.
    pub text: String,
    /// The provider it names. Only pi has several.
    pub provider: Option<String>,
    /// A prompt the session holds got this for an answer, so it can carry
    /// on with that prompt.
    pub turn_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginCard {
    pub kind: AgentKind,
    pub ask: LoginAsk,
}

/// What the plain `screen` of a session of `kind` says about logging in, if
/// that is the last thing on it. Talk of logging in earlier in the
/// conversation does not count.
pub fn read_login(kind: AgentKind, screen: &str) -> Option<LoginAsk> {
    let rows: Vec<&str> = screen.lines().collect();
    match kind {
        AgentKind::Claude => claude(&rows),
        AgentKind::Codex => codex(&rows),
        AgentKind::Antigravity => antigravity(&rows),
        AgentKind::Pi => pi(&rows),
    }
}

fn ask(text: &str, turn_failed: bool) -> LoginAsk {
    let mut short: String = text.chars().take(TEXT_MAX).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    LoginAsk {
        text: short,
        provider: None,
        turn_failed,
    }
}

/// `rows` as one line, single-spaced.
fn joined(rows: &[&str]) -> String {
    rows.iter()
        .flat_map(|r| r.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Claude Code's error is its last message, right above the input box. A
/// session with no turn yet says it in the footer.
fn claude(rows: &[&str]) -> Option<LoginAsk> {
    let input = input_row(rows)?;
    let marks = ['⎿', '∷', '●', '⏺', '❯'];
    let above = &rows[..input - 1];
    if let Some(start) = above
        .iter()
        .rposition(|r| r.trim_start().starts_with(marks))
    {
        let said = joined(&above[start..]);
        let said = said.trim_start_matches(marks).trim();
        let yours = above[start].trim_start().starts_with('❯');
        if !yours
            && (said.ends_with("· Please run /login") || said.starts_with("Please run /login ·"))
        {
            return Some(ask(said, true));
        }
    }
    rows[input..]
        .iter()
        .skip_while(|r| !is_rule(r))
        .any(|r| r.contains("Not logged in · run /login"))
        .then(|| ask("Not logged in", false))
}

/// Codex asks how to sign in before it opens. Later, its last message is an
/// error, marked `■`.
fn codex(rows: &[&str]) -> Option<LoginAsk> {
    let shows = |text: &str| rows.iter().any(|r| r.contains(text));
    if shows("Sign in with ChatGPT") && shows("Sign in with Device Code") {
        return Some(ask("Codex asks you to sign in before it starts", false));
    }
    let input = rows.iter().rposition(|r| r.starts_with('›'))?;
    let start = rows[..input]
        .iter()
        .rposition(|r| r.starts_with(['■', '•', '›']))
        .filter(|&i| rows[i].starts_with('■'))?;
    let said = joined(&rows[start..input]);
    let said = said.trim_start_matches('■').trim();
    let lower = said.to_lowercase();
    [
        "sign in again",
        "log in again",
        "codex login",
        "401 unauthorized",
    ]
    .iter()
    .any(|w| lower.contains(w))
    .then(|| ask(said, true))
}

/// How many of the last rows with text are searched for Antigravity's error.
const ANTIGRAVITY_ROWS: usize = 12;

/// Antigravity shows its sign-in menu before it opens. The errors are as
/// its program words them.
fn antigravity(rows: &[&str]) -> Option<LoginAsk> {
    if rows
        .iter()
        .any(|r| r.contains("You are currently not signed in"))
    {
        return Some(ask("You are currently not signed in", false));
    }
    let texts: Vec<&str> = rows
        .iter()
        .copied()
        .filter(|r| !r.trim().is_empty())
        .collect();
    let end = joined(&texts[texts.len().saturating_sub(ANTIGRAVITY_ROWS)..]);
    [
        "authentication expired; please sign in again",
        "login' to sign in",
        "login` to sign in",
    ]
    .iter()
    .any(|w| end.contains(w))
    .then(|| ask("Antigravity asks you to sign in again", true))
}

/// pi's error is the last thing above its input box, which is two rules.
/// Warnings of other things may follow it as pi starts.
fn pi(rows: &[&str]) -> Option<LoginAsk> {
    let bottom = rows.iter().rposition(|r| is_rule(r))?;
    let mut end = rows[..bottom].iter().rposition(|r| is_rule(r))?;
    loop {
        let start = rows[..end].iter().rposition(|r| {
            let r = r.trim_start();
            r.starts_with("Error: ") || r.starts_with("Warning: ")
        })?;
        let said = joined(&rows[start..end]);
        if let Some(said) = said.strip_prefix("Error: ") {
            return pi_ask(said);
        }
        let found = said.strip_prefix("Warning: ").and_then(pi_ask);
        if found.is_some() {
            return found;
        }
        end = start;
    }
}

/// The ask in pi's error `said`, if it is about logging in. An error that
/// comes before a model is called is not in the session file, nor is the
/// prompt that got it.
fn pi_ask(said: &str) -> Option<LoginAsk> {
    // A long path or word can be cut anywhere by the screen's width.
    let tight = |s: &str| s.split_whitespace().collect::<String>();
    let whole = tight(said);
    let ends = |s: &str| whole.ends_with(&tight(s));
    let no_login = (whole.contains(&tight("Use /login to log into a provider"))
        && (ends("models.md") || ends("Then use /model to select a model.")))
        || ends("to re-authenticate.");
    let refused = ends("to send a report to the developers.")
        && ["OAuth refresh failed for", "(401)", "status=401"]
            .iter()
            .any(|w| whole.contains(&tight(w)));
    if !no_login && !refused {
        return None;
    }
    let text = said.split(" See:").next().unwrap_or(said);
    let mut found = ask(text, refused);
    found.provider = pi_provider(said);
    Some(found)
}

/// The provider pi's error names, under the name `pi auth login` takes.
fn pi_provider(said: &str) -> Option<String> {
    let after = |mark: &str| said.split_once(mark).map(|(_, rest)| rest);
    let name = after("Run '/login ")
        .or_else(|| after("OAuth refresh failed for "))
        .or_else(|| after("No API key found for "))
        .map(str::to_string)
        // "OpenAI API error (401)"
        .or_else(|| said.split_once(" API error").map(|(p, _)| p.to_lowercase()))?;
    let name: String = name
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    // "No API key found for the selected model."
    (!name.is_empty() && name != "the").then_some(name)
}

/// The shell command that logs in to `kind`. `headless` is for a machine
/// with no browser of its own, as over SSH.
pub fn command(kind: AgentKind, provider: Option<&str>, headless: bool) -> String {
    let with = |command: &str, flag: &str| {
        if headless {
            format!("{command} {flag}")
        } else {
            command.to_string()
        }
    };
    match kind {
        // It prints its link and takes a pasted code either way.
        AgentKind::Claude => "claude auth login".into(),
        AgentKind::Codex => with("codex login", "--device-auth"),
        AgentKind::Antigravity => with("agy login", "--no-browser"),
        AgentKind::Pi => match provider {
            Some(p) => with(&format!("pi auth login {}", shell_quote(p)), "--no-browser"),
            None => with(
                "printf 'Provider (such as anthropic, openai or google): '; read -r p; \
                 pi auth login \"$p\"",
                "--no-browser",
            ),
        },
    }
}

impl App {
    /// Makes a card for each session that asks for a login, and drops the
    /// cards of those that no longer do.
    pub(crate) fn note_logins(&mut self, agents: &[Agent]) {
        let now = self.now;
        self.logins_settling
            .retain(|_, since| now.is_some_and(|n| n.duration_since(*since) < SETTLE));
        self.logins_in_window.retain(|pane| {
            agents
                .iter()
                .any(|a| a.id.pane == *pane && a.login.is_some())
        });
        let gone: Vec<u64> = self
            .queue
            .iter()
            .filter(|c| matches!(c.kind, CardKind::Login(_)))
            .filter(|c| !agents.iter().any(|a| a.id == c.agent && a.login.is_some()))
            .map(|c| c.id)
            .collect();
        for id in gone {
            self.queue.remove(id);
        }
        for a in agents {
            let Some(ask) = &a.login else { continue };
            if self.logins_in_window.contains(&a.id.pane)
                || self.logins_settling.contains_key(&a.id.pane)
            {
                continue;
            }
            // Its last message is the error, which this card shows.
            self.drop_questions(false, |id| *id == a.id);
            if let Some(card) = self
                .queue
                .cards_mut()
                .find(|c| c.agent == a.id && matches!(c.kind, CardKind::Login(_)))
            {
                if let CardKind::Login(lc) = &mut card.kind {
                    lc.ask = ask.clone();
                }
                continue;
            }
            self.next_card_id += 1;
            self.queue.push(Card {
                id: self.next_card_id,
                checkout: a.checkout.clone().unwrap_or_else(|| Checkout::new(&a.cwd)),
                agent: a.id.clone(),
                // The session can do nothing until you are logged in.
                created: SystemTime::UNIX_EPOCH,
                kind: CardKind::Login(LoginCard {
                    kind: a.kind,
                    ask: ask.clone(),
                }),
            });
        }
    }

    /// Enter logs in; g goes to the session's window; x leaves it to be
    /// done there. `F`, as on any card, hands the work to another agent.
    pub(crate) fn on_login_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(card) = self.queue.current() else {
            return Vec::new();
        };
        let (id, pane) = (card.id, card.agent.pane.clone());
        let CardKind::Login(lc) = &card.kind else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Enter => {
                let effect = Effect::Login {
                    kind: lc.kind,
                    provider: lc.ask.provider.clone(),
                };
                if !self.settled(id) {
                    self.too_quick("login");
                    return Vec::new();
                }
                vec![effect]
            }
            KeyCode::Char('g') => vec![Effect::GoToWindow { pane }],
            KeyCode::Char('x') => {
                self.queue.remove(id);
                self.logins_in_window.insert(pane);
                self.set_status("Left the login to the session's window");
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// `:login`: logs in to the agent of session `id`, else to the one new
    /// sessions start with.
    pub(crate) fn log_in(&mut self, id: Option<AgentId>) -> Vec<Effect> {
        if !self.practice_agents.is_empty() {
            self.set_status("The tour's sessions are made up: :login works on real ones");
            return Vec::new();
        }
        let agent = id.and_then(|id| self.agent(&id));
        vec![Effect::Login {
            kind: agent.map_or(self.starts, |a| a.kind),
            provider: agent
                .and_then(|a| a.login.as_ref())
                .and_then(|l| l.provider.clone()),
        }]
    }

    /// The login window closed. Logged in, every session that asked for
    /// this login restarts on it. One with text typed in its box is left
    /// alone, so the text is not lost.
    pub(crate) fn on_login_done(
        &mut self,
        kind: AgentKind,
        provider: Option<String>,
        result: Result<bool, String>,
    ) -> Vec<Effect> {
        let product = kind.product();
        match result {
            Ok(true) => {}
            Ok(false) => {
                self.set_status(format!("Not logged in to {product}"));
                return Vec::new();
            }
            Err(e) => {
                self.set_status(format!("Could not log in to {product}: {e}"));
                return Vec::new();
            }
        }
        let same =
            |asked: &Option<String>| asked.is_none() || provider.is_none() || *asked == provider;
        let asking: Vec<Agent> = self
            .agents
            .iter()
            .filter(|a| a.kind == kind && a.login.as_ref().is_some_and(|l| same(&l.provider)))
            .cloned()
            .collect();
        let (mut restarted, mut typed_in) = (Vec::new(), Vec::new());
        let mut effects = Vec::new();
        for a in asking {
            let pane = a.id.pane.clone();
            let card = self
                .queue
                .iter()
                .find(|c| c.agent == a.id && matches!(c.kind, CardKind::Login(_)))
                .map(|c| c.id);
            if let Some(id) = card {
                self.queue.remove(id);
            }
            if matches!(a.input, InputBox::Holding(_)) {
                self.logins_in_window.insert(pane);
                typed_in.push(a.window_name);
                continue;
            }
            if let Some(now) = self.now {
                self.logins_settling.insert(pane.clone(), now);
            }
            self.restarted.insert(pane, a.id.clone());
            restarted.push(a.window_name.clone());
            effects.push(Effect::RestartLoggedIn {
                agent: a.id,
                carry_on: a.login.is_some_and(|l| l.turn_failed),
                session: OpenSession {
                    tmux_session: a.session,
                    group: a.group,
                    window: a.window_name,
                    dir: a.cwd,
                    session_id: a.session_id,
                    agent: a.kind,
                },
            });
        }
        let mut said = format!("Logged in to {product}");
        if !restarted.is_empty() {
            said.push_str(&format!(": restarting {}", restarted.join(", ")));
        }
        if !typed_in.is_empty() {
            said.push_str(&format!(
                ". Not restarted, as you have typed there: {}",
                typed_in.join(", ")
            ));
        }
        if restarted.is_empty() && typed_in.is_empty() {
            said.push_str(". X restarts a session that still uses the old login");
        }
        self.set_status(said);
        effects
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::app::Msg;
    use crate::app::tests::{agent, app, key};

    const RULE: &str = "────────────────────";

    /// Claude Code 2.1's screen, its last message `said`.
    fn claude_screen(said: &str, footer: &str) -> String {
        format!("❯ say hi\n{said}\n\n{RULE}\n❯ Once fixed, send a message\n{RULE}\n  {footer}\n\n")
    }

    #[test]
    fn claude_codes_login_errors_are_read_but_not_talk_of_them() {
        let read = |said: &str| read_login(AgentKind::Claude, &claude_screen(said, "⏵⏵ auto"));
        for (said, text) in [
            (
                "  ⎿  Not logged in · Please run /login",
                "Not logged in · Please run /login",
            ),
            (
                "∷ Login expired · Please run /login",
                "Login expired · Please run /login",
            ),
            (
                "  ⎿  Please run /login · API Error: 403 Attention\n     Required!",
                "Please run /login · API Error: 403 Attention Required!",
            ),
        ] {
            let found = read(said).unwrap();
            assert_eq!(found.text, text);
            assert!(found.turn_failed);
        }
        for said in [
            "● The card shows when it says Please run /login on screen.",
            "  ⎿  Not logged in · Please run /login\n\n❯ try again\n\n● Done.",
            "  ⎿  Not logged in · Please run /login\n\n❯ try again",
            "❯ why does it say Not logged in · Please run /login",
        ] {
            assert_eq!(read(said), None, "{said}");
        }
    }

    #[test]
    fn a_new_claude_session_says_it_in_its_footer() {
        let screen = claude_screen("● Hi.", "⏵⏵ auto mode on      Not logged in · run /login");
        let found = read_login(AgentKind::Claude, &screen).unwrap();
        assert!(!found.turn_failed, "there is nothing to carry on with");
    }

    #[test]
    fn codex_asks_as_it_starts_and_after_a_refused_call() {
        let start = "  Welcome to Codex, OpenAI's command-line coding agent\n\n\
                     > 1. Sign in with ChatGPT\n     Usage included\n\n  \
                     2. Sign in with Device Code\n";
        assert!(!read_login(AgentKind::Codex, start).unwrap().turn_failed);
        let error = "› say hi\n\n■ Your access token could not be refreshed because your refresh \
                     token was revoked. Please log out and\nsign in again.\n\n";
        let found = read_login(AgentKind::Codex, &format!("{error}› \n\n  /w/api\n")).unwrap();
        assert!(found.turn_failed && found.text.ends_with("sign in again."));
        let later = format!("{error}› again\n\n• Done.\n\n› \n");
        assert_eq!(read_login(AgentKind::Codex, &later), None);
        let other = "■ stream disconnected before completion\n\n› \n";
        assert_eq!(read_login(AgentKind::Codex, other), None);
    }

    #[test]
    fn antigravity_asks_as_it_starts_and_when_its_login_expired() {
        let start = " Welcome to the Antigravity CLI. You are currently not signed in.\n\n \
                     Select login method:\n > 1. Continue with Google\n";
        assert!(
            !read_login(AgentKind::Antigravity, start)
                .unwrap()
                .turn_failed
        );
        let expired = "authentication expired; please sign in again\n\n> \n";
        assert!(
            read_login(AgentKind::Antigravity, expired)
                .unwrap()
                .turn_failed
        );
        assert_eq!(read_login(AgentKind::Antigravity, "Done.\n\n> \n"), None);
    }

    /// pi 1.11's screen, its last message `said`.
    fn pi_screen(said: &str) -> String {
        format!(" say hi\n\n{said}\n\n{RULE}\n\n{RULE}\n~/w (main)\n0.0%/0 (auto)\n")
    }

    #[test]
    fn pis_errors_are_read_with_their_provider() {
        let read = |said: &str| read_login(AgentKind::Pi, &pi_screen(said));
        let no_key = " Error: No API key found for the selected model.\n\n Use /login to log into \
                      a provider via OAuth or API key. See:\n /n/docs/providers.md\n /n/do\n cs/models.md";
        let found = read(no_key).unwrap();
        assert_eq!(found.provider, None);
        assert!(!found.turn_failed, "pi did not keep the prompt");
        assert_eq!(
            found.text,
            "No API key found for the selected model. Use /login to log into a provider via \
             OAuth or API key."
        );
        let expired = " Error: Authentication failed for \"openai-codex\". Credentials may have \
                       expired or network is\n unavailable. Run '/login openai-codex' to re-authenticate.";
        assert_eq!(
            read(expired).unwrap().provider.as_deref(),
            Some("openai-codex")
        );
        let bug = " If this looks like a pi bug, use /bug to send a report to the developers.";
        let refresh = format!(
            " Error: OAuth refresh failed for anthropic: Anthropic token refresh request \
             failed.\n     at postJson\n{bug}"
        );
        let found = read(&refresh).unwrap();
        assert_eq!(found.provider.as_deref(), Some("anthropic"));
        assert!(found.turn_failed);
        let key = format!(" Error: OpenAI API error (401): {{\"message\":\"Incorrect\"}}\n{bug}");
        assert_eq!(read(&key).unwrap().provider.as_deref(), Some("openai"));
        let busy = format!(" Error: OpenAI API error (529): overloaded\n{bug}");
        assert_eq!(read(&busy), None);
        assert_eq!(read(&format!("{refresh}\n\n again\n\n Hi there.")), None);
        let start = " Warning: No models available. Use /login to log into a provider via OAuth \
                     or API key. See:\n /n/docs/models.md\n\n Warning: tmux extended-keys is off.";
        assert!(!read(start).unwrap().turn_failed);
        assert_eq!(read(" Warning: tmux extended-keys is off."), None);
    }

    #[test]
    fn each_agent_logs_in_with_its_own_command() {
        let run = |kind, provider, headless| command(kind, provider, headless);
        assert_eq!(run(AgentKind::Claude, None, true), "claude auth login");
        assert_eq!(run(AgentKind::Codex, None, false), "codex login");
        assert_eq!(
            run(AgentKind::Codex, None, true),
            "codex login --device-auth"
        );
        assert_eq!(
            run(AgentKind::Antigravity, None, true),
            "agy login --no-browser"
        );
        assert_eq!(
            run(AgentKind::Pi, Some("anthropic"), false),
            "pi auth login 'anthropic'"
        );
        assert!(run(AgentKind::Pi, None, true).ends_with("pi auth login \"$p\" --no-browser"));
    }

    fn asking(pane: &str, pid: u32, name: &str, kind: AgentKind) -> Agent {
        let mut a = agent(pane, pid, name, "/w/api", true);
        a.kind = kind;
        a.login = Some(ask("Login expired · Please run /login", true));
        a
    }

    fn login_cards(a: &App) -> usize {
        a.queue
            .iter()
            .filter(|c| matches!(c.kind, CardKind::Login(_)))
            .count()
    }

    #[test]
    fn logging_in_restarts_every_session_of_that_agent_that_asked() {
        let mut a = app();
        let start = Instant::now();
        a.update(Msg::Tick(start));
        let mut typed = asking("%3", 3, "docs", AgentKind::Codex);
        typed.input = InputBox::Holding("half a message".into());
        let agents = vec![
            asking("%1", 1, "api", AgentKind::Codex),
            asking("%2", 2, "web", AgentKind::Codex),
            typed,
            asking("%4", 4, "ops", AgentKind::Claude),
        ];
        a.update(Msg::Agents(agents.clone()));
        assert_eq!(login_cards(&a), 4);
        let screen = crate::ui::tests::render(&a, 100, 24);
        assert!(screen.contains("Codex is logged out"), "{screen}");
        assert!(screen.contains("Login expired"), "{screen}");

        let later = start + Duration::from_secs(5);
        a.update(Msg::Tick(later));
        assert_eq!(
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), later)),
            [Effect::Login {
                kind: AgentKind::Codex,
                provider: None
            }]
        );
        let done = |ok| Msg::LoginDone {
            kind: AgentKind::Codex,
            provider: None,
            result: ok,
        };
        assert!(a.update(done(Ok(false))).is_empty());
        assert_eq!(login_cards(&a), 4, "closed without logging in");
        let effects = a.update(done(Ok(true)));
        let restarted: Vec<&str> = effects
            .iter()
            .map(|e| match e {
                Effect::RestartLoggedIn {
                    agent,
                    carry_on: true,
                    ..
                } => agent.pane.as_str(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(restarted, ["%1", "%2"]);
        assert_eq!(login_cards(&a), 1, "Claude's stays");

        // The old error is still on the resumed screens for a moment.
        a.update(Msg::Agents(agents.clone()));
        assert_eq!(login_cards(&a), 1);
        // Later it is a new one.
        a.update(Msg::Tick(later + SETTLE));
        a.update(Msg::Agents(agents));
        assert_eq!(login_cards(&a), 3, "but not where you were typing");
    }

    #[test]
    fn the_card_goes_with_the_error_and_x_leaves_it_to_the_window() {
        let mut a = app();
        let asks = asking("%1", 1, "api", AgentKind::Claude);
        let mut fine = asks.clone();
        fine.login = None;
        a.update(Msg::Agents(vec![asks.clone()]));
        a.update(Msg::Agents(vec![fine.clone()]));
        assert_eq!(login_cards(&a), 0);
        a.update(Msg::Agents(vec![asks.clone()]));
        a.update(key('x'));
        a.update(Msg::Agents(vec![asks.clone()]));
        assert_eq!(login_cards(&a), 0);
        a.update(Msg::Agents(vec![fine]));
        a.update(Msg::Agents(vec![asks]));
        assert_eq!(login_cards(&a), 1, "asked again");
    }

    #[test]
    fn the_error_makes_no_question_card_as_well() {
        let mut a = app();
        let asks = asking("%1", 1, "api", AgentKind::Claude);
        a.update(Msg::Agents(vec![asks.clone()]));
        a.update(Msg::LastMessage {
            agent: asks.id.clone(),
            checkout: asks.checkout.clone().unwrap(),
            text: "Login expired · Please run /login".into(),
            at: SystemTime::now(),
        });
        assert_eq!(a.queue.len(), 1);
    }

    #[test]
    fn colon_login_is_for_the_picked_session_or_the_default_agent() {
        let mut a = app();
        let run = |a: &mut App| {
            for c in [':', 'l'] {
                a.update(key(c));
            }
            a.update(Msg::Key(KeyEvent::from(KeyCode::Enter), Instant::now()))
        };
        let login = |kind| {
            [Effect::Login {
                kind,
                provider: None,
            }]
        };
        assert_eq!(run(&mut a), login(a.starts));
        let mut pi = agent("%1", 1, "api", "/w/api", true);
        pi.kind = AgentKind::Pi;
        a.update(Msg::Agents(vec![pi]));
        assert_eq!(run(&mut a), login(AgentKind::Pi));
    }
}
