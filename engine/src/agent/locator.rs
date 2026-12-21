//! Agent executable discovery: custom path → login-shell PATH → fixed
//! candidates, each validated by running `--version` (AgentLocator.swift).

use crate::host::{self, HostCommand};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Which agent CLI to locate (upstream `AgentEngine`); Claude is the
/// default, Codex the alternate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    /// Any agent that speaks the Agent Client Protocol over stdio; the
    /// settings name which one ([`crate::agent::acp`]).
    Acp,
}

impl AgentKind {
    /// The executable name searched for in PATH directories.
    pub fn command(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Acp => "",
        }
    }

    /// The user-facing engine name (AgentLocator.swift:11-16).
    pub fn display_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude Code",
            AgentKind::Codex => "Codex",
            AgentKind::Acp => "ACP agent",
        }
    }

    /// What the not-signed-in row tells the user to run
    /// (AgentLocator.swift:25-30).
    pub fn login_command(self) -> &'static str {
        match self {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex login",
            AgentKind::Acp => "",
        }
    }

    /// `AgentEngine(rawValue:) ?? .claude`: unknown engine strings read
    /// claude.
    pub fn from_raw(raw: &str) -> Self {
        match raw {
            "codex" => AgentKind::Codex,
            "acp" => AgentKind::Acp,
            _ => AgentKind::Claude,
        }
    }
}

/// A located agent: a validated executable and its `--version` output
/// (upstream `AgentLocator.State.found`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentPath {
    pub path: PathBuf,
    pub version: String,
}

/// Expand a bare `~` or `~/` prefix against `home`; any other path returns
/// unchanged (`~user` forms never expand — `NSString.expandingTildeInPath`).
pub fn expand_tilde(path: &str, home: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else if path == "~" {
        home.to_string()
    } else {
        path.to_string()
    }
}

/// Fixed candidate executables for `kind`, in upstream order
/// (AgentLocator.swift:53-61), adapted for Linux:
/// home-relative install dirs first, then the system locations —
/// /opt/homebrew is macOS-only and does not port; /usr/bin joins. The codex
/// set drops claude's `~/.claude/local` (claude's native installer's dir)
/// and keeps the dirs codex's npm/cargo installers use. Relative entries
/// resolve against `home`.
pub fn home_candidates(kind: AgentKind, home: &Path) -> Vec<PathBuf> {
    let candidates: &[&str] = match kind {
        AgentKind::Claude => &[
            ".claude/local/claude",
            ".local/bin/claude",
            ".cargo/bin/claude",
            ".npm-global/bin/claude",
            "/usr/local/bin/claude",
            "/usr/bin/claude",
        ],
        AgentKind::Codex => &[
            ".local/bin/codex",
            ".npm-global/bin/codex",
            ".cargo/bin/codex",
            "/usr/local/bin/codex",
            "/usr/bin/codex",
        ],
        AgentKind::Acp => &[],
    };
    candidates
        .iter()
        .map(|rel| {
            if rel.starts_with('/') {
                PathBuf::from(rel)
            } else {
                home.join(rel)
            }
        })
        .collect()
}

/// Locate the agent: custom path (tilde-expanded, validated) → merged
/// login-shell PATH dirs in order → [`home_candidates`] in order. The first
/// candidate whose `--version` exits 0 wins (upstream `locate()`).
pub fn find_agent(kind: AgentKind, custom_path: Option<&str>) -> Option<AgentPath> {
    let home = crate::agent::guard::home();
    let env = shell_env();
    let name = kind.command();

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(custom) = custom_path.filter(|c| !c.is_empty()) {
        candidates.push(PathBuf::from(expand_tilde(custom, &home)));
    }
    if let Some(path) = env.get("PATH") {
        candidates.extend(path.split(':').map(|dir| Path::new(dir).join(name)));
    }
    candidates.extend(home_candidates(kind, Path::new(&home)));

    let stubs = crate::agent::guard::active().then(crate::agent::guard::stub_dir);
    for candidate in candidates {
        // a stub that refuses to run means "not installed": the search never
        // goes on to a real agent further down the PATH
        if stubs.as_ref().is_some_and(|dir| candidate.starts_with(dir)) {
            return None;
        }
        if !is_executable_file(&candidate) {
            continue;
        }
        if let Some(version) = validate(&candidate, &env) {
            return Some(AgentPath {
                path: candidate,
                version,
            });
        }
    }
    None
}

/// The directories executable discovery searches: the env's PATH dirs in
/// order, with `~/.local/bin` appended when absent (the fallback dir
/// upstream's uv install relies on that a default PATH may lack).
pub(crate) fn executable_dirs(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let home = crate::agent::guard::home();
    let mut dirs: Vec<PathBuf> = env
        .get("PATH")
        .map(|path| path.split(':').map(PathBuf::from).collect())
        .unwrap_or_default();
    let local = Path::new(&home).join(".local/bin");
    if !dirs.contains(&local) {
        dirs.push(local);
    }
    dirs
}

/// First searchable directory holding an executable file `name` (upstream
/// `ShellEnvironment.locate`, which PATH-searches without validating).
pub fn find_executable(name: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    executable_dirs(env)
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// The environment agents are spawned with: the current environment with
/// `PATH` replaced by the login-shell PATH plus the fallback dirs appended
/// (ShellEnvironment.swift).
pub fn shell_env() -> HashMap<String, String> {
    let home = crate::agent::guard::home();
    let mut env = host::base_env();
    env.insert("PATH".to_string(), merged_path(&home));
    if crate::agent::guard::active() {
        env.insert("HOME".to_string(), home);
    }
    env
}

/// Login-shell PATH dirs with the fallback dirs appended when absent
/// (ShellEnvironment's `path()`).
fn merged_path(home: &str) -> String {
    let mut dirs: Vec<String> = Vec::new();
    // stubs first, so a test that looks a real agent up by name finds one
    // that refuses to run; and no login shell, which would run the
    // developer's profile
    let login = if crate::agent::guard::active() {
        dirs.push(
            crate::agent::guard::stub_dir()
                .to_string_lossy()
                .into_owned(),
        );
        std::env::var("PATH").ok()
    } else {
        login_path_output()
    };
    dirs.extend(
        login
            .map(|path| path.split(':').map(str::to_string).collect::<Vec<_>>())
            .unwrap_or_default(),
    );
    for dir in fallback_dirs(home) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

fn fallback_dirs(home: &str) -> Vec<String> {
    [
        "~/.local/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/sbin",
        "/sbin",
    ]
    .iter()
    .map(|dir| expand_tilde(dir, home))
    .collect()
}

/// The PATH a fresh login shell computes for the current HOME. `PATH` is
/// stripped from the login shell's environment so the output is rebuilt from
/// the profile files rather than inherited — upstream gets the same effect by
/// running the login shell from a GUI app whose inherited PATH is minimal.
/// `$SHELL` runs when present, `/bin/bash` otherwise; profile noise before
/// the echo is skipped by taking the last non-empty line.
fn login_path_output() -> Option<String> {
    let shells = [
        host::base_env().remove("SHELL"),
        Some("/bin/bash".to_string()),
    ];
    for shell in shells.into_iter().flatten() {
        let Ok(out) = HostCommand::new(&shell)
            .args(["-lc", "echo $PATH"])
            .env_remove("PATH")
            .into_std()
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(line) = text.lines().rev().map(str::trim).find(|l| !l.is_empty()) {
            return Some(line.to_string());
        }
    }
    None
}

/// `FileManager.isExecutableFile`: a regular file with an execute bit.
pub(crate) fn is_executable_file(path: &Path) -> bool {
    host::is_executable_file(path)
}

/// Run `--version`; the version is the whole trimmed stdout when the exit
/// status is 0 (upstream `version(of:)`).
fn validate(path: &Path, env: &HashMap<String, String>) -> Option<String> {
    let out = HostCommand::new(path)
        .arg("--version")
        .envs(env)
        .into_std()
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
