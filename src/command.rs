//! `:`, aq's command line. Each command does what a key does, for when you
//! remember a name and not the key.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// The only one that takes an argument: the command to run.
    Check,
    Help,
    Login,
    Model,
    New,
    Open,
    Quit,
    Restart,
    Settings,
    Tour,
    Update,
}

/// Every command: its name, the key that does the same, and what it does.
pub const COMMANDS: [(&str, Command, &str, &str); 11] = [
    (
        "check",
        Command::Check,
        "",
        "and a command: peer mode runs it on each finished turn",
    ),
    ("help", Command::Help, "F1", "the help page"),
    ("login", Command::Login, "", "log in to the session's agent"),
    (
        "model",
        Command::Model,
        "m",
        "switch the session's model (Claude Code)",
    ),
    ("new", Command::New, "N", "a new session in this project"),
    ("open", Command::Open, "O", "open a workspace"),
    ("quit", Command::Quit, "Q", "quit aq"),
    (
        "restart",
        Command::Restart,
        "X",
        "restart the session, to pick up changes",
    ),
    ("settings", Command::Settings, "F4", "the settings window"),
    ("tour", Command::Tour, "F2", "the tour again"),
    (
        "update",
        Command::Update,
        "",
        "update the agents and restart old sessions",
    ),
];

/// The commands whose names start with what is typed, spaces aside.
pub fn matching(
    typed: &str,
) -> impl Iterator<Item = &'static (&'static str, Command, &'static str, &'static str)> {
    let name = typed.split_whitespace().next().unwrap_or("");
    let argument = !argument(typed).is_empty();
    COMMANDS
        .iter()
        .filter(move |c| c.0.starts_with(name) && (!argument || c.1 == Command::Check))
}

/// What is typed after the command's name.
pub fn argument(typed: &str) -> &str {
    typed
        .trim()
        .split_once(char::is_whitespace)
        .map_or("", |(_, rest)| rest.trim())
}

/// The command typed: its name, or the start of only one name, so `:q`
/// quits as in vim.
pub fn parse(typed: &str) -> Option<Command> {
    if typed.trim().is_empty() {
        return None;
    }
    let mut found = matching(typed);
    match (found.next(), found.next()) {
        (Some(c), None) => Some(c.1),
        _ => None,
    }
}

/// What Tab fills in: the rest of the one command that matches.
pub fn completion(typed: &str) -> Option<&'static str> {
    // Past the name there is nothing to complete.
    if !argument(typed).is_empty() {
        return None;
    }
    parse(typed)
        .and_then(|c| COMMANDS.iter().find(|n| n.1 == c))
        .map(|c| c.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_or_the_start_of_one_names_a_command() {
        assert_eq!(parse("settings"), Some(Command::Settings));
        assert_eq!(parse(" set "), Some(Command::Settings));
        assert_eq!(parse("q"), Some(Command::Quit));
        assert_eq!(parse("t"), Some(Command::Tour));
        assert_eq!(parse(""), None);
        assert_eq!(parse("sx"), None);
        assert_eq!(completion("se"), Some("settings"));
        assert_eq!(completion("x"), None);
        assert_eq!(matching("").count(), COMMANDS.len());
    }

    #[test]
    fn only_check_takes_an_argument() {
        assert_eq!(parse("check"), Some(Command::Check));
        assert_eq!(parse("c cargo test"), Some(Command::Check));
        assert_eq!(argument(" check  cargo test -q "), "cargo test -q");
        assert_eq!(argument("check"), "");
        assert_eq!(completion("ch"), Some("check"));
        assert_eq!(completion("check cargo"), None, "Tab keeps what is typed");
        assert_eq!(parse("quit now"), None);
    }

    #[test]
    fn each_name_starts_with_a_letter_of_its_own() {
        // So one letter is always enough.
        for (name, ..) in COMMANDS {
            assert_eq!(parse(&name[..1]), parse(name), "{name}");
        }
    }
}
