//! Where a program runs: the one place that decides how to start, signal and
//! probe a program the user's machine provides (the agent CLI, `uv`, Python,
//! a terminal emulator).
//!
//! Outside a Flatpak sandbox a [`HostCommand`] is the plain
//! [`std::process::Command`] it describes. Inside one, nothing the user
//! installed is visible, so the same description becomes a
//! `flatpak-spawn --host` call: the Flatpak session helper starts the program
//! on the host with the host's pid namespace, environment and filesystem.
//!
//! What that means for callers:
//! - the local child is `flatpak-spawn`, so [`RunningProcess::pid`] is a
//!   sandbox pid. Signals sent to it are forwarded to the host program
//!   (SIGINT to its process group, SIGTERM to the program itself), and its
//!   exit status is the program's (`128 + n` when a signal killed it);
//! - `--watch-bus` makes the helper interrupt the program when the sandbox's
//!   bus connection goes away, so a crashed or quit app leaves no host child;
//! - `cwd` and the environment are applied on the host. The host program
//!   starts from the helper's environment (the user's session), never the
//!   sandbox's, unless the caller clears it;
//! - a pid a host program reports about itself (the warm builder's forked
//!   build) belongs to the host's namespace: [`PidSpace::Host`].
//!
//! `CAD_STUDIO_FLATPAK_SPAWN` names the `flatpak-spawn` to use and switches
//! the portal route on outside a sandbox; tests point it at a fake.
//!
//! Programs that work inside the sandbox (`zip`, `xdg-open`, `ps`, `kill` on a
//! local pid) keep using [`std::process::Command`] directly.
//!
//! [`RunningProcess::pid`]: crate::processes::RunningProcess

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

/// Names the `flatpak-spawn` executable and forces the portal route.
pub const SPAWNER_ENV: &str = "CAD_STUDIO_FLATPAK_SPAWN";

/// Present in every Flatpak sandbox.
const FLATPAK_INFO: &str = "/.flatpak-info";

/// The manifest's app id, quoted in the message shown when the sandbox
/// cannot reach the host.
const APP_ID: &str = "net.brownhouse.CadStudio";

/// How host programs start.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Direct,
    Portal(PathBuf),
}

fn route() -> Route {
    if let Some(spawner) = std::env::var_os(SPAWNER_ENV).filter(|value| !value.is_empty()) {
        return Route::Portal(PathBuf::from(spawner));
    }
    static IN_SANDBOX: OnceLock<bool> = OnceLock::new();
    if *IN_SANDBOX.get_or_init(|| Path::new(FLATPAK_INFO).exists()) {
        Route::Portal(PathBuf::from("flatpak-spawn"))
    } else {
        Route::Direct
    }
}

/// Whether host programs go through the Flatpak session helper.
pub fn through_portal() -> bool {
    route() != Route::Direct
}

/// Which pid namespace a pid belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidSpace {
    /// This process's own namespace: a direct child, or `flatpak-spawn`.
    Local,
    /// The host's namespace: a pid a host program printed about itself.
    Host,
}

impl PidSpace {
    /// Whether `ps` and `kill` here can see the pid. A host pid is local
    /// when programs start directly.
    pub fn is_local(self) -> bool {
        self == PidSpace::Local || !through_portal()
    }
}

#[derive(Debug, Clone)]
enum EnvOp {
    Clear,
    Set(OsString, OsString),
    Remove(OsString),
}

/// A program to run on the user's machine; the subset of
/// [`std::process::Command`] the app uses, turned into the right local
/// command by [`HostCommand::into_std`].
#[derive(Debug, Clone)]
pub struct HostCommand {
    program: OsString,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    env: Vec<EnvOp>,
    /// Whether the host program ends when the app's bus connection does.
    watch: bool,
    /// Whether the program outlives the app and owns no pipe of its own.
    detached: bool,
}

impl HostCommand {
    pub fn new(program: impl AsRef<OsStr>) -> Self {
        HostCommand {
            program: program.as_ref().to_os_string(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            watch: true,
            detached: false,
        }
    }

    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    pub fn current_dir(mut self, dir: impl AsRef<Path>) -> Self {
        self.cwd = Some(dir.as_ref().to_path_buf());
        self
    }

    /// Start from an empty environment (call before the `env` setters).
    pub fn env_clear(mut self) -> Self {
        self.env.push(EnvOp::Clear);
        self
    }

    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Self {
        self.env.push(EnvOp::Set(
            key.as_ref().to_os_string(),
            value.as_ref().to_os_string(),
        ));
        self
    }

    pub fn envs<I, K, V>(mut self, vars: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<OsStr>,
        V: AsRef<OsStr>,
    {
        for (key, value) in vars {
            self = self.env(key, value);
        }
        self
    }

    pub fn env_remove(mut self, key: impl AsRef<OsStr>) -> Self {
        self.env.push(EnvOp::Remove(key.as_ref().to_os_string()));
        self
    }

    /// A program that keeps running after the app quits (a terminal the user
    /// asked for). Through the portal it also stops watching the app and
    /// drops the app's stdio; a direct start is unchanged.
    pub fn detached(mut self) -> Self {
        self.watch = false;
        self.detached = true;
        self
    }

    /// The local command that runs this program on the host.
    pub fn into_std(self) -> Command {
        match route() {
            Route::Direct => self.direct(),
            Route::Portal(spawner) => self.portal(&spawner),
        }
    }

    pub fn into_tokio(self) -> tokio::process::Command {
        self.into_std().into()
    }

    fn direct(self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        if let Some(dir) = &self.cwd {
            command.current_dir(dir);
        }
        for op in &self.env {
            match op {
                EnvOp::Clear => command.env_clear(),
                EnvOp::Set(key, value) => command.env(key, value),
                EnvOp::Remove(key) => command.env_remove(key),
            };
        }
        command
    }

    fn portal(self, spawner: &Path) -> Command {
        let mut command = Command::new(spawner);
        command.arg("--host");
        if self.watch {
            command.arg("--watch-bus");
        }
        if let Some(dir) = &self.cwd {
            let mut flag = OsString::from("--directory=");
            flag.push(dir);
            command.arg(flag);
        }
        // the helper applies --clear-env before the other flags, whatever
        // their order, so a clear anywhere in the list clears first
        if self.env.iter().any(|op| matches!(op, EnvOp::Clear)) {
            command.arg("--clear-env");
        }
        // Values never go on the command line: argv is readable by every
        // user of the machine. They travel in a memfd the child inherits.
        let mut block = Vec::new();
        for op in &self.env {
            match op {
                EnvOp::Clear => {}
                EnvOp::Set(key, value) => {
                    block.extend_from_slice(key.as_bytes());
                    block.push(b'=');
                    block.extend_from_slice(value.as_bytes());
                    block.push(0);
                }
                EnvOp::Remove(key) => {
                    let mut flag = OsString::from("--unset-env=");
                    flag.push(key);
                    command.arg(flag);
                }
            }
        }
        if !block.is_empty() {
            match env_block_fd(&block) {
                Ok(fd) => {
                    command.arg(format!("--env-fd={ENV_FD}"));
                    // The descriptor is close-on-exec everywhere else, so
                    // children started at the same moment never see it.
                    let raw = fd.as_raw_fd();
                    // SAFETY: only async-signal-safe calls (dup2, fcntl).
                    unsafe {
                        command.pre_exec(move || {
                            let _keep = &fd;
                            if raw == ENV_FD {
                                let flags = libc::fcntl(raw, libc::F_GETFD);
                                if flags < 0
                                    || libc::fcntl(raw, libc::F_SETFD, flags & !libc::FD_CLOEXEC)
                                        < 0
                                {
                                    return Err(io::Error::last_os_error());
                                }
                            } else if libc::dup2(raw, ENV_FD) < 0 {
                                return Err(io::Error::last_os_error());
                            }
                            Ok(())
                        });
                    }
                }
                Err(error) => {
                    // Start fails visibly rather than running with the wrong environment.
                    let message = format!("cannot pass the environment to the host: {error}");
                    unsafe {
                        command.pre_exec(move || Err(io::Error::other(message.clone())));
                    }
                }
            }
        }
        command.arg("--").arg(&self.program).args(&self.args);
        if self.detached {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        }
        command
    }
}

/// The descriptor number the environment block has in the spawner process.
const ENV_FD: RawFd = 9;

/// An anonymous file holding `block`, for `flatpak-spawn --env-fd`. A file,
/// not a pipe: the spawner reopens it by path, and an environment larger than
/// a pipe buffer cannot block the writer.
fn env_block_fd(block: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: memfd_create has no memory-safety preconditions.
    let raw = unsafe { libc::memfd_create(c"cad-studio-env".as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a fresh descriptor nobody else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut file = std::fs::File::from(fd);
    file.write_all(block)?;
    Ok(file.into())
}

/// Send `sig` (`-INT`, `-TERM`, `-0`) to a pid with `kill`. A local pid is
/// signalled from here; a host pid from the host when programs go through the
/// portal.
pub fn signal(pid: u32, sig: &str, space: PidSpace) -> io::Result<()> {
    let mut command = if space.is_local() {
        let mut command = Command::new("/bin/kill");
        command.arg(sig).arg(pid.to_string());
        command
    } else {
        HostCommand::new("kill")
            .arg(sig)
            .arg(pid.to_string())
            .into_std()
    };
    let delivered = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())?;
    if delivered {
        Ok(())
    } else {
        Err(io::Error::other(format!("kill {sig} {pid} did not land")))
    }
}

/// A folder both the app and host programs can read and write, for sockets
/// and files a host program is told about. Inside a sandbox `/tmp` is the
/// sandbox's own, so the app's per-app runtime folder
/// (`$XDG_RUNTIME_DIR/app/$FLATPAK_ID`, the same path on the host) stands in
/// for it. Without a portal this is the ordinary temp folder.
pub fn shared_temp_dir() -> PathBuf {
    if through_portal()
        && let (Some(runtime), Some(id)) = (
            std::env::var_os("XDG_RUNTIME_DIR"),
            std::env::var_os("FLATPAK_ID"),
        )
    {
        let dir = Path::new(&runtime).join("app").join(id);
        if dir.is_dir() {
            return dir;
        }
    }
    std::env::temp_dir()
}

/// The environment host programs inherit by default: this process's own, or
/// the user session's when programs go through the portal (the sandbox's
/// `XDG_*`, library paths and `FLATPAK_*` mean nothing there). Read once per
/// spawner.
pub fn base_env() -> HashMap<String, String> {
    let Route::Portal(spawner) = route() else {
        return std::env::vars().collect();
    };
    static CACHE: Mutex<Option<(PathBuf, HashMap<String, String>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached_for, env)) = cache.as_ref()
        && *cached_for == spawner
    {
        return env.clone();
    }
    let env = host_env().unwrap_or_else(|| {
        // no host to ask: the few variables a shell needs, all of which the
        // sandbox shares with the host
        ["HOME", "USER", "LOGNAME", "LANG", "SHELL"]
            .into_iter()
            .filter_map(|key| Some((key.to_string(), std::env::var(key).ok()?)))
            .collect()
    });
    *cache = Some((spawner, env.clone()));
    env
}

fn host_env() -> Option<HashMap<String, String>> {
    let output = HostCommand::new("env")
        .arg("-0")
        .into_std()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        output
            .stdout
            .split(|&byte| byte == 0)
            .filter_map(|entry| {
                let entry = String::from_utf8_lossy(entry);
                let (key, value) = entry.split_once('=')?;
                Some((key.to_string(), value.to_string()))
            })
            .collect(),
    )
}

/// A regular file with an execute bit, checked where the program will run.
pub fn is_executable_file(path: &Path) -> bool {
    if !through_portal() {
        use std::os::unix::fs::PermissionsExt;
        return match std::fs::metadata(path) {
            Ok(meta) => meta.is_file() && meta.permissions().mode() & 0o111 != 0,
            Err(_) => false,
        };
    }
    HostCommand::new("sh")
        .args(["-c", "[ -f \"$1\" ] && [ -x \"$1\" ]", "sh"])
        .arg(path)
        .into_std()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Whether host programs can start at all. Direct starts always can. Through
/// the portal the sandbox needs permission to talk to the Flatpak session
/// helper; the error says how to grant it. A success is remembered per
/// spawner, a failure is retried on the next call so granting the permission
/// takes effect without a restart.
pub fn ensure_available() -> io::Result<()> {
    let result = probe_available();
    *LAST_FAILURE.lock().unwrap_or_else(|e| e.into_inner()) =
        result.as_ref().err().map(|error| error.to_string());
    result
}

/// The message of the latest failed [`ensure_available`], for status lines
/// that refuse work without running the probe themselves. `None` once a
/// probe has succeeded or before any failed.
pub fn unavailable_reason() -> Option<String> {
    LAST_FAILURE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

static LAST_FAILURE: Mutex<Option<String>> = Mutex::new(None);

fn probe_available() -> io::Result<()> {
    let Route::Portal(spawner) = route() else {
        return Ok(());
    };
    static OK_FOR: Mutex<Option<PathBuf>> = Mutex::new(None);
    {
        let ok = OK_FOR.lock().unwrap_or_else(|e| e.into_inner());
        if ok.as_ref() == Some(&spawner) {
            return Ok(());
        }
    }
    let output = HostCommand::new("true")
        .into_std()
        .stdin(Stdio::null())
        .output()
        .map_err(|error| io::Error::other(format!("cannot run {}: {error}", spawner.display())))?;
    if output.status.success() {
        *OK_FOR.lock().unwrap_or_else(|e| e.into_inner()) = Some(spawner);
        return Ok(());
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "this Flatpak cannot start programs on the host. Allow it with: \
             flatpak override --user --talk-name=org.freedesktop.Flatpak {APP_ID} ({})",
            reason.lines().next().unwrap_or("no details").trim()
        ),
    ))
}
