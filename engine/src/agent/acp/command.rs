//! Which command an ACP agent runs: a named preset or the user's own command
//! line, split into argv and checked for an executable.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agent::locator;
use crate::settings::Settings;

/// The id that selects the user's own command.
pub const CUSTOM: &str = "custom";

/// A known ACP agent.
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub argv: &'static [&'static str],
    /// An older spelling of the ACP flag: the last argument is swapped for it
    /// when `--help` does not mention the current one.
    pub legacy_flag: Option<&'static str>,
    /// What the user installs when the program is missing.
    pub install: &'static str,
}

/// The agents the settings list offers, before "custom".
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "gemini",
        label: "Gemini CLI",
        argv: &["gemini", "--acp"],
        legacy_flag: Some("--experimental-acp"),
        install: "Install it with npm install -g @google/gemini-cli",
    },
    Preset {
        id: "claude-acp",
        label: "Claude Code (ACP adapter)",
        argv: &["npx", "-y", "@agentclientprotocol/claude-agent-acp"],
        legacy_flag: None,
        install: "Install Node.js, which provides npx",
    },
    Preset {
        id: "codex-acp",
        label: "Codex (ACP adapter)",
        argv: &["npx", "-y", "@agentclientprotocol/codex-acp"],
        legacy_flag: None,
        install: "Install Node.js, which provides npx",
    },
];

/// The preset with this id.
pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|preset| preset.id == id)
}

/// The agent's name for messages: the preset's label, else the program name.
pub fn display_name(settings: &Settings) -> String {
    match preset(&settings.acp_agent) {
        Some(preset) => preset.label.to_string(),
        None => split(settings.acp_command.as_deref().unwrap_or(""))
            .and_then(|argv| argv.into_iter().next())
            .map(|program| {
                Path::new(&program)
                    .file_name()
                    .map_or(program.clone(), |name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "The agent".to_string()),
    }
}

/// Why no agent can start, as a plain sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable(pub String);

/// The argv to spawn: program resolved to a path, then its arguments.
pub fn resolve(settings: &Settings) -> Result<Vec<String>, Unavailable> {
    resolve_in(settings, &locator::shell_env())
}

/// [`resolve`] against a given environment.
pub fn resolve_in(
    settings: &Settings,
    env: &HashMap<String, String>,
) -> Result<Vec<String>, Unavailable> {
    resolve_with(settings, env, HELP_TIMEOUT)
}

/// How long `<agent> --help` may take.
const HELP_TIMEOUT: Duration = Duration::from_secs(10);

/// [`resolve_in`] with a chosen limit for the `--help` probe.
pub fn resolve_with(
    settings: &Settings,
    env: &HashMap<String, String>,
    help_timeout: Duration,
) -> Result<Vec<String>, Unavailable> {
    let (argv, install) = match preset(&settings.acp_agent) {
        Some(preset) => (
            preset.argv.iter().map(|part| part.to_string()).collect(),
            preset.install.to_string(),
        ),
        None => {
            let line = settings.acp_command.as_deref().unwrap_or("").trim();
            if line.is_empty() {
                return Err(Unavailable(
                    "No command is set. Enter the command that starts the agent.".into(),
                ));
            }
            let argv = split(line).ok_or_else(|| {
                Unavailable("The command has an unclosed quote. Check it and try again.".into())
            })?;
            (argv, String::new())
        }
    };
    let Some((program, rest)) = argv.split_first() else {
        return Err(Unavailable("No command is set.".into()));
    };
    let name = display_name(settings);
    match find_program(program, env) {
        Some(path) => {
            let mut resolved = vec![path.to_string_lossy().into_owned()];
            resolved.extend(rest.iter().cloned());
            if let Some(legacy) = preset(&settings.acp_agent).and_then(|p| p.legacy_flag)
                && let Some(flag) = resolved.last().cloned()
            {
                match help_mentions(&path, &flag, env, help_timeout) {
                    Some(true) => {}
                    Some(false) => *resolved.last_mut().expect("not empty") = legacy.to_string(),
                    None => {
                        let secs = help_timeout.as_secs().max(1);
                        let unit = if secs == 1 { "second" } else { "seconds" };
                        return Err(Unavailable(format!(
                            "{name} did not answer \"{program} --help\" within {secs} {unit}."
                        )));
                    }
                }
            }
            Ok(resolved)
        }
        None if install.is_empty() => Err(Unavailable(format!(
            "{name} is not installed: \"{program}\" was not found."
        ))),
        None => Err(Unavailable(format!(
            "{name} is not installed: \"{program}\" was not found. {install}."
        ))),
    }
}

/// Whether `program --help` lists `flag`; `None` when it does not finish in
/// `limit`, in which case the process is killed.
fn help_mentions(
    program: &Path,
    flag: &str,
    env: &HashMap<String, String>,
    limit: Duration,
) -> Option<bool> {
    use std::process::Stdio;
    let mut command = crate::host::HostCommand::new(program)
        .arg("--help")
        .envs(env)
        .into_std();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().ok()?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(out)) => Some(
            String::from_utf8_lossy(&out.stdout).contains(flag)
                || String::from_utf8_lossy(&out.stderr).contains(flag),
        ),
        Ok(Err(_)) => Some(false),
        Err(_) => {
            let _ = crate::host::signal(pid, "-KILL", crate::host::PidSpace::Local);
            None
        }
    }
}

/// The program as an executable file: a path as given (`~` expanded), else
/// the first match on the login PATH.
fn find_program(program: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    if program.contains('/') || program.starts_with('~') {
        let home = crate::agent::guard::home();
        let path = PathBuf::from(locator::expand_tilde(program, &home));
        return locator::is_executable_file(&path).then_some(path);
    }
    locator::find_executable(program, env)
}

/// Split a command line into words: whitespace separates, single and double
/// quotes group, a backslash escapes the next character outside single
/// quotes. `None` when a quote is left open.
pub fn split(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next() {
                Some(next @ ('"' | '\\')) => word.push(next),
                Some(next) => {
                    word.push('\\');
                    word.push(next);
                }
                None => word.push('\\'),
            },
            (Some(_), c) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                started = true;
            }
            (None, '\\') => {
                if let Some(next) = chars.next() {
                    word.push(next);
                    started = true;
                }
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        words.push(word);
    }
    Some(words)
}
