//! Programs started from inside a Flatpak sandbox go through
//! `flatpak-spawn --host`. These tests point `CAD_STUDIO_FLATPAK_SPAWN` at
//! the fake in fixtures/fake-flatpak-spawn, which records its argv and runs
//! the program under a fixed "host" environment, so the arguments, the
//! environment, the folder, the exit codes and the signals can be checked
//! without a sandbox. The fake's host pid space is this machine's, so a host
//! pid in these tests is a real local pid.
#![cfg(target_os = "linux")]

mod common;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine::agent::locator::shell_env;
use engine::host::{self, HostCommand, PidSpace};
use engine::processes::{Line, RunningProcess, spawn_streaming};
use engine::python::env::{EnvEvent, EnvFailure, EnvLog};
use tokio::sync::Mutex;

/// The process environment is global, so every test holds this while it
/// sets `CAD_STUDIO_FLATPAK_SPAWN` and the fake's own variables.
static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn fake_spawner() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/fake-flatpak-spawn/flatpak-spawn")
}

struct Portal {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    dir: PathBuf,
    log: PathBuf,
}

impl Portal {
    /// Route host programs through `spawner`, logging to a fresh file.
    async fn with(spawner: &Path) -> Portal {
        let guard = ENV_LOCK.lock().await;
        let dir = std::env::temp_dir().join(format!("cad-host-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("calls.log");
        // SAFETY: ENV_LOCK serializes every test that touches the environment.
        unsafe {
            std::env::set_var(host::SPAWNER_ENV, spawner);
            std::env::set_var("FAKE_SPAWN_LOG", &log);
            std::env::set_var("CAD_STUDIO_RUNNING_PROCESSES", dir.join("registry"));
        }
        Portal {
            _guard: guard,
            dir,
            log,
        }
    }

    async fn new() -> Portal {
        Portal::with(&fake_spawner()).await
    }

    /// The argv of every call the fake received, one string per call. The
    /// availability probe (`true`) runs once per spawner for the whole test
    /// binary, so which test sees it depends on the order: it is left out.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix("argv: "))
            .filter(|argv| *argv != "--host --watch-bus -- true")
            .map(String::from)
            .collect()
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        // SAFETY: still holding ENV_LOCK (the guard drops after this body).
        unsafe {
            std::env::remove_var(host::SPAWNER_ENV);
            std::env::remove_var("FAKE_SPAWN_LOG");
            std::env::remove_var("CAD_STUDIO_RUNNING_PROCESSES");
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

struct Finished {
    stdout: Vec<String>,
    stderr: String,
    code: Option<i32>,
}

async fn finish(mut proc: RunningProcess) -> Finished {
    let mut stdout = Vec::new();
    while let Some(line) = proc.lines.recv().await {
        if let Line::Stdout(text) = line {
            stdout.push(text);
        }
    }
    Finished {
        stdout,
        stderr: proc.stderr_text.await.unwrap(),
        code: proc.exit_status.await.unwrap().code(),
    }
}

async fn run(portal: &Portal, cmd: &[&str], env: &[(&str, &str)]) -> Finished {
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    finish(spawn_streaming(&argv(cmd), &portal.dir, &env).unwrap()).await
}

#[tokio::test]
async fn a_spawn_becomes_one_host_call_with_folder_and_a_cleared_environment() {
    let portal = Portal::new().await;
    run(
        &portal,
        &["/bin/echo", "a", "-c"],
        &[("ONE", "1"), ("TWO", "x=y")],
    )
    .await;
    let dir = portal.dir.display();
    assert_eq!(
        portal.calls(),
        vec![format!(
            "--host --watch-bus --directory={dir} --clear-env --env-fd=9 -- /bin/echo a -c"
        ),]
    );
}

/// Every process whose command line contains `needle`.
fn processes_with_in_cmdline(needle: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if String::from_utf8_lossy(&cmdline).contains(needle) {
            found.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    found
}

#[tokio::test]
async fn environment_values_reach_the_program_but_never_appear_in_any_command_line() {
    let portal = Portal::new().await;
    let secret = "sk-test-5f0c2a91-not-a-real-key";
    let proc = spawn_streaming(
        &argv(&["/bin/sh", "-c", "echo \"got=$API_KEY\"; sleep 3"]),
        &portal.dir,
        &[
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("API_KEY".to_string(), secret.to_string()),
        ],
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let visible = processes_with_in_cmdline(secret);
    let logged = portal.calls().join("\n");
    let out = finish(proc).await;
    assert!(
        out.stdout
            .iter()
            .any(|line| line.contains(&format!("got={secret}"))),
        "the value reaches the program: {:?}",
        out.stdout
    );
    assert!(
        visible.is_empty(),
        "no process lists the value in its command line: pids {visible:?}"
    );
    assert!(!logged.contains(secret), "{logged}");
}

#[tokio::test]
async fn an_environment_larger_than_a_pipe_buffer_still_arrives() {
    let portal = Portal::new().await;
    // a value near the single-string limit plus many variables: over 400 KB in all, far past a pipe buffer
    let mut env = vec![
        ("PATH".to_string(), "/usr/bin:/bin".to_string()),
        ("HUGE".to_string(), "x".repeat(100_000)),
    ];
    env.extend((0..3000).map(|i| (format!("VAR_{i}"), "y".repeat(100))));
    let out = finish(
        spawn_streaming(
            &argv(&["/bin/sh", "-c", "printf '%s %s' \"${#HUGE}\" \"$VAR_2999\""]),
            &portal.dir,
            &env,
        )
        .unwrap(),
    )
    .await;
    assert_eq!(out.code, Some(0), "{:?}", out.stderr);
    assert_eq!(out.stdout.join(""), format!("100000 {}", "y".repeat(100)));
}

#[tokio::test]
async fn the_environment_descriptor_is_not_inherited_by_other_children() {
    let portal = Portal::new().await;
    let plain = std::process::Command::new("/bin/sh");
    let mut plain = plain;
    // started while a portal command (and its memfd) exists
    let held = HostCommand::new("/bin/true")
        .env_clear()
        .env("K", "V")
        .into_std();
    let out = plain.args(["-c", "ls -l /proc/self/fd"]).output().unwrap();
    drop(held);
    let fds = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        !fds.contains("memfd:"),
        "an unrelated child must not hold the environment memfd: {fds}"
    );
    drop(portal);
}

#[tokio::test]
async fn arguments_arrive_whole_and_the_host_environment_replaces_the_sandbox_one() {
    let portal = Portal::new().await;
    // SAFETY: ENV_LOCK is held by `portal`.
    unsafe { std::env::set_var("SANDBOX_ONLY_VAR", "1") };
    let out = run(
        &portal,
        &["/usr/bin/env", "-0"],
        &[("PATH", "/usr/bin:/bin"), ("KEPT", "yes")],
    )
    .await;
    unsafe { std::env::remove_var("SANDBOX_ONLY_VAR") };
    let seen = out.stdout.join("\n");
    assert!(
        seen.contains("KEPT=yes"),
        "caller's variable reaches the host: {seen}"
    );
    assert!(
        !seen.contains("SANDBOX_ONLY_VAR") && !seen.contains("FROM_HOST"),
        "a cleared environment holds only what the caller passed: {seen}"
    );

    let echoed = run(
        &portal,
        &[
            "/bin/sh",
            "-c",
            "printf '%s|' \"$@\"",
            "sh",
            "a b",
            "-c",
            "",
        ],
        &[],
    )
    .await;
    assert_eq!(echoed.stdout, vec!["a b|-c||".to_string()]);
}

#[tokio::test]
async fn host_programs_run_in_the_given_folder() {
    let portal = Portal::new().await;
    let out = run(&portal, &["/bin/pwd"], &[]).await;
    assert_eq!(out.stdout, vec![portal.dir.display().to_string()]);
}

#[tokio::test]
async fn streams_stdout_and_stderr_and_reports_the_exit_code() {
    let portal = Portal::new().await;
    let out = run(
        &portal,
        &["/bin/sh", "-c", "echo out; echo err >&2; exit 7"],
        &[],
    )
    .await;
    assert_eq!(out.stdout, vec!["out".to_string()]);
    assert_eq!(out.stderr.trim(), "err");
    assert_eq!(out.code, Some(7));
}

#[tokio::test]
async fn a_program_the_host_cannot_start_fails_with_the_helpers_message() {
    let portal = Portal::new().await;
    let out = run(&portal, &["/nonexistent/prog"], &[]).await;
    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr.contains("Failed to execute child process"),
        "{}",
        out.stderr
    );
}

#[tokio::test]
async fn a_sandbox_without_the_portal_permission_says_how_to_grant_it() {
    let dir = std::env::temp_dir().join(format!("cad-host-missing-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let wrapper = dir.join("flatpak-spawn");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nFAKE_SPAWN_PORTAL=missing exec {} \"$@\"\n",
            fake_spawner().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(
        &wrapper,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let portal = Portal::with(&wrapper).await;

    let error = match spawn_streaming(&argv(&["/bin/true"]), &portal.dir, &[]) {
        Ok(_) => panic!("a start must fail when the host cannot be reached"),
        Err(error) => error,
    };
    let text = error.to_string();
    assert!(
        text.contains(
            "flatpak override --user --talk-name=org.freedesktop.Flatpak net.brownhouse.CadStudio"
        ),
        "{text}"
    );
    assert!(
        text.contains("ServiceUnknown"),
        "the helper's own words ride along: {text}"
    );
    assert!(
        !portal.calls().iter().any(|call| call.contains("/bin/true")),
        "no program call goes out once the probe fails"
    );
    assert!(
        !host::is_executable_file(Path::new("/bin/true")),
        "the host is unreachable"
    );
    assert_eq!(
        host::unavailable_reason().as_deref(),
        Some(text.as_str()),
        "status lines can show the same reason without probing"
    );

    // the setup check reports the reason instead of "missing"
    let mut handle =
        engine::python::env::check(&dir.join("venv"), &engine::python::env::streaming_spawn());
    let mut log = String::new();
    let finished = loop {
        match handle.events.recv().await.expect("the check finishes") {
            EnvEvent::Log(EnvLog::Text(line)) => log.push_str(&line),
            EnvEvent::Finished(result) => break result,
            _ => {}
        }
    };
    match finished {
        Err(EnvFailure::HostUnavailable(message)) => {
            assert!(
                message.contains("--talk-name=org.freedesktop.Flatpak"),
                "{message}"
            );
            assert!(
                log.contains("--talk-name=org.freedesktop.Flatpak"),
                "details log: {log}"
            );
        }
        other => panic!("expected HostUnavailable, got {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn interrupt_reaches_the_host_program_through_the_spawner() {
    let portal = Portal::new().await;
    let mut proc = spawn_streaming(
        &argv(&[
            "/bin/sh",
            "-c",
            "trap 'echo got-int; exit 3' INT; echo ready; while :; do sleep 0.05; done",
        ]),
        &portal.dir,
        &[("PATH".to_string(), "/usr/bin:/bin".to_string())],
    )
    .unwrap();
    wait_for_line(&mut proc, "ready").await;
    proc.interrupt();
    let out = finish(proc).await;
    assert_eq!(out.stdout, vec!["got-int".to_string()]);
    assert_eq!(out.code, Some(3));
}

#[tokio::test]
async fn a_program_that_ignores_interrupt_is_terminated_after_three_seconds() {
    let portal = Portal::new().await;
    let mut proc = spawn_streaming(
        &argv(&[
            "/bin/sh",
            "-c",
            "trap '' INT; echo ready; while :; do sleep 0.05; done",
        ]),
        &portal.dir,
        &[("PATH".to_string(), "/usr/bin:/bin".to_string())],
    )
    .unwrap();
    wait_for_line(&mut proc, "ready").await;
    let started = std::time::Instant::now();
    proc.interrupt();
    let out = tokio::time::timeout(Duration::from_secs(10), finish(proc))
        .await
        .expect("the escalation ended the program");
    assert_eq!(
        out.code,
        Some(143),
        "the fake reports a SIGTERM death as 128 + 15"
    );
    assert!(
        started.elapsed() >= Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn a_host_pid_is_signalled_from_the_host_and_a_local_pid_from_here() {
    let portal = Portal::new().await;
    let mut local = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let mut remote = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();

    host::signal(local.id(), "-TERM", PidSpace::Local).unwrap();
    assert!(
        portal.calls().is_empty(),
        "a local pid never goes through the spawner"
    );
    assert!(!local.wait().unwrap().success());

    host::signal(remote.id(), "-TERM", PidSpace::Host).unwrap();
    assert_eq!(
        portal.calls(),
        vec![format!("--host --watch-bus -- kill -TERM {}", remote.id())]
    );
    assert!(!remote.wait().unwrap().success());
    assert!(
        host::signal(remote.id(), "-0", PidSpace::Host).is_err(),
        "a probe of a gone pid fails"
    );
}

#[tokio::test]
async fn the_host_environment_comes_from_the_host_and_executables_are_checked_there() {
    let portal = Portal::new().await;
    // SAFETY: ENV_LOCK is held by `portal`.
    unsafe { std::env::set_var("SANDBOX_ONLY_VAR", "1") };
    let base = host::base_env();
    let shell = shell_env();
    unsafe { std::env::remove_var("SANDBOX_ONLY_VAR") };
    assert_eq!(
        base.get("HOME").map(String::as_str),
        Some("/home/host-user")
    );
    assert!(!base.contains_key("SANDBOX_ONLY_VAR"));
    assert_eq!(shell.get("FROM_HOST").map(String::as_str), Some("1"));
    assert!(!shell.contains_key("SANDBOX_ONLY_VAR"));

    assert!(
        portal
            .calls()
            .iter()
            .any(|call| call.contains("--unset-env=PATH -- /bin/sh -lc echo $PATH")),
        "the login shell's PATH is read on the host, from a clean PATH: {:?}",
        portal.calls()
    );

    assert!(host::is_executable_file(Path::new("/bin/sh")));
    assert!(
        !host::is_executable_file(Path::new("/etc/hostname")),
        "a file without an execute bit"
    );
    assert!(
        !host::is_executable_file(Path::new("/usr/bin")),
        "a directory"
    );
    assert!(!host::is_executable_file(Path::new("/nonexistent/x")));
    let calls = portal.calls();
    assert!(
        calls
            .iter()
            .any(|call| call.contains("-- sh -c") && call.ends_with(" sh /bin/sh")),
        "the check ran on the host: {calls:?}"
    );
}

#[tokio::test]
async fn files_a_host_program_must_reach_go_to_the_apps_shared_runtime_folder() {
    let portal = Portal::new().await;
    let runtime = portal.dir.join("run");
    std::fs::create_dir_all(runtime.join("app/net.example.App")).unwrap();
    let restore = (
        std::env::var_os("XDG_RUNTIME_DIR"),
        std::env::var_os("FLATPAK_ID"),
    );
    // SAFETY: ENV_LOCK is held by `portal`.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", &runtime);
        std::env::set_var("FLATPAK_ID", "net.example.App");
    }
    let shared = host::shared_temp_dir();
    let warm = engine::python::warm::work_dir();
    // no such folder under the runtime dir: the ordinary temp folder
    unsafe { std::env::set_var("FLATPAK_ID", "net.example.Missing") };
    let fallback = host::shared_temp_dir();
    unsafe {
        match &restore.0 {
            Some(value) => std::env::set_var("XDG_RUNTIME_DIR", value),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
        match &restore.1 {
            Some(value) => std::env::set_var("FLATPAK_ID", value),
            None => std::env::remove_var("FLATPAK_ID"),
        }
    }
    assert_eq!(shared, runtime.join("app/net.example.App"));
    assert!(
        warm.starts_with(&shared),
        "the warm builder's socket lives where the host can reach it: {warm:?}"
    );
    assert_eq!(fallback, std::env::temp_dir());
}

#[tokio::test]
async fn a_detached_program_does_not_watch_the_app() {
    let portal = Portal::new().await;
    let mut child = HostCommand::new("/bin/true")
        .detached()
        .into_std()
        .spawn()
        .unwrap();
    child.wait().unwrap();
    assert_eq!(portal.calls(), vec!["--host -- /bin/true".to_string()]);
}

#[tokio::test]
async fn without_the_portal_a_host_command_is_the_plain_command() {
    let _guard = ENV_LOCK.lock().await;
    // SAFETY: ENV_LOCK is held.
    unsafe { std::env::remove_var(host::SPAWNER_ENV) };
    if Path::new("/.flatpak-info").exists() {
        return; // these tests themselves run in a sandbox
    }
    let command = HostCommand::new("/bin/echo")
        .args(["x", "y"])
        .current_dir("/tmp")
        .env("K", "V")
        .env_remove("DROP")
        .detached()
        .into_std();
    assert_eq!(command.get_program(), "/bin/echo");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        vec![OsString::from("x"), OsString::from("y")]
    );
    assert_eq!(command.get_current_dir(), Some(Path::new("/tmp")));
    let envs: HashMap<_, _> = command.get_envs().collect();
    assert_eq!(
        envs.get(std::ffi::OsStr::new("K")),
        Some(&Some(std::ffi::OsStr::new("V")))
    );
    assert_eq!(envs.get(std::ffi::OsStr::new("DROP")), Some(&None));
    assert!(host::ensure_available().is_ok());
    assert_eq!(host::shared_temp_dir(), std::env::temp_dir());
    assert!(host::is_executable_file(Path::new("/bin/sh")));
    assert!(!host::is_executable_file(Path::new("/etc/hostname")));
}

async fn wait_for_line(proc: &mut RunningProcess, wanted: &str) {
    let found = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(line) = proc.lines.recv().await {
            if matches!(&line, Line::Stdout(text) if text == wanted) {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(found, Ok(true), "the program printed {wanted:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_warm_build_signals_the_builds_host_pid_from_the_host() {
    use engine::python::model::{BuildEvent, BuildOutcome};
    use engine::python::warm::WarmBuilder;

    let portal = Portal::new().await;
    let python = std::process::Command::new("sh")
        .args(["-c", "command -v python3"])
        .output()
        .unwrap();
    let python = PathBuf::from(String::from_utf8(python.stdout).unwrap().trim());
    let builder = WarmBuilder::start_with_modules(&python, &portal.dir.join("warm"), &[])
        .await
        .expect("the server starts through the spawner");
    let root = portal.dir.join("project");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("model.py"),
        "import time\nprint('building', flush=True)\ntime.sleep(30)\n",
    )
    .unwrap();

    let mut handle = builder.run(&root).unwrap();
    let pid = handle.pid().expect("the server reported the build's pid");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(BuildEvent::Line(line))) if line == "building" => break,
            Ok(Some(_)) => continue,
            other => panic!("the build never printed: {other:?}"),
        }
    }
    handle.cancel();
    let outcome = loop {
        match tokio::time::timeout_at(deadline, handle.events.recv()).await {
            Ok(Some(BuildEvent::Finished(outcome))) => break outcome,
            Ok(Some(_)) => continue,
            other => panic!("the build never finished: {other:?}"),
        }
    };
    assert_eq!(outcome, BuildOutcome::Interrupted);
    assert!(
        portal
            .calls()
            .contains(&format!("--host --watch-bus -- kill -INT {pid}")),
        "the build's pid is the host's, so the signal goes through the host: {:?}",
        portal.calls()
    );
}
