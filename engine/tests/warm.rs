//! python::warm tests: the fork-server protocol over a bare system python3
//! (no build123d — the server's module list is argv, so the fork/pipe
//! machinery is testable without the venv).

use std::path::PathBuf;
use std::time::Duration;

use engine::python::model::BuildEvent;
use engine::python::warm::WarmBuilder;

/// The tests register build children in the process registry, whose path is
/// a process-global env override: serialize like python_model's ENV_LOCK.
static ENV_LOCK: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

fn system_python() -> PathBuf {
    PathBuf::from("python3")
}

/// A temp project whose model.py is `script`.
fn tmp_project(tag: &str, script: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("cad-warm-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("model.py"), script).unwrap();
    root
}

/// A warm server over the system python with no warm modules, plus the
/// registry override scoped to the test's lifetime.
async fn server(tag: &str) -> (WarmBuilder, PathBuf) {
    let _env = std::env::var_os("CAD_STUDIO_RUNNING_PROCESSES");
    // SAFETY: every server() call is inside ENV_LOCK.
    unsafe {
        std::env::set_var(
            "CAD_STUDIO_RUNNING_PROCESSES",
            std::env::temp_dir().join(format!("cad-warm-registry-{tag}.jsonl")),
        );
    }
    let dir = std::env::temp_dir().join(format!("cad-warm-server-{tag}-{}", uuid::Uuid::new_v4()));
    let builder = WarmBuilder::start_with_modules(&system_python(), &dir, &[])
        .await
        .expect("system python starts the server");
    (builder, dir)
}

/// Drain a build to its Finished event (10 s bound).
async fn finish(handle: &mut engine::python::model::BuildHandle) -> Vec<BuildEvent> {
    let mut events = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(event)) = tokio::time::timeout_at(deadline, handle.events.recv()).await {
        let done = matches!(event, BuildEvent::Finished(_));
        events.push(event);
        if done {
            break;
        }
    }
    events
}

#[tokio::test]
async fn a_successful_build_streams_both_streams_then_success() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, _dir) = server("ok").await;
    let root = tmp_project(
        "ok",
        "import sys\nprint('to stdout')\nprint('to stderr', file=sys.stderr)\n",
    );
    let mut handle = builder.run(&root).expect("warm run starts");
    let events = finish(&mut handle).await;
    assert!(events.contains(&BuildEvent::Line("to stdout".into())));
    assert!(events.contains(&BuildEvent::Line("to stderr".into())));
    assert!(matches!(
        events.last(),
        Some(BuildEvent::Finished(
            engine::python::model::BuildOutcome::Success
        ))
    ));
}

/// A module that delays the server's bind stands in for a busy machine.
#[tokio::test]
async fn a_started_server_accepts_a_build_at_once_even_when_its_socket_is_slow() {
    let _lock = ENV_LOCK.lock().await;
    let dir = std::env::temp_dir().join(format!("cad-warm-slow-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("slow_bind.py"),
        "import socket, time\n\
         class Slow(socket.socket):\n    \
         def bind(self, *a):\n        time.sleep(0.5)\n        super().bind(*a)\n\
         socket.socket = Slow\n",
    )
    .unwrap();
    let builder = WarmBuilder::start_with_modules(&system_python(), &dir, &["slow_bind"])
        .await
        .expect("system python starts the server");
    let root = tmp_project("slow", "print('built')\n");
    let mut handle = builder
        .run(&root)
        .expect("the socket is there once start returns");
    let events = finish(&mut handle).await;
    assert!(events.contains(&BuildEvent::Line("built".into())));
}

#[tokio::test]
async fn a_failing_build_carries_the_stderr_text_and_its_last_line() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, _) = server("fail").await;
    let root = tmp_project(
        "fail",
        "import sys\nprint('noise')\nprint('boom one', file=sys.stderr)\nprint('boom last', file=sys.stderr)\nsys.exit(1)\n",
    );
    let mut handle = builder.run(&root).expect("warm run starts");
    let events = finish(&mut handle).await;
    let Some(BuildEvent::Finished(engine::python::model::BuildOutcome::Failed {
        last_line,
        output,
    })) = events.last()
    else {
        panic!("expected a failed outcome, got {:?}", events.last());
    };
    assert_eq!(last_line.as_deref(), Some("boom last"));
    assert!(
        output.contains("boom one"),
        "output keeps the whole text: {output}"
    );
}

#[tokio::test]
async fn consecutive_builds_from_one_server_are_clean() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, _) = server("twice").await;
    for expected in (1..=2).map(|n| format!("run {n}")) {
        let root = tmp_project("twice", &format!("print('{expected}')\n"));
        let mut handle = builder.run(&root).expect("warm run starts");
        let events = finish(&mut handle).await;
        assert!(events.contains(&BuildEvent::Line(expected)));
        assert!(matches!(
            events.last(),
            Some(BuildEvent::Finished(
                engine::python::model::BuildOutcome::Success
            ))
        ));
    }
}

#[tokio::test]
async fn cancelling_interrupts_the_fork_child() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, _) = server("cancel").await;
    let root = tmp_project("cancel", "import time\nprint('working')\ntime.sleep(30)\n");
    let mut handle = builder.run(&root).expect("warm run starts");
    // give the child a moment to be inside the sleep, then cancel
    tokio::time::sleep(Duration::from_millis(300)).await;
    handle.cancel();
    let events = finish(&mut handle).await;
    assert!(matches!(
        events.last(),
        Some(BuildEvent::Finished(
            engine::python::model::BuildOutcome::Interrupted
        ))
    ));
}

#[tokio::test]
async fn a_dead_server_fails_the_run_not_the_caller() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, _) = server("dead").await;
    assert!(builder.alive());
    engine::processes::terminate_pid(builder.pid());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!builder.alive(), "server is gone once signalled");
    let root = tmp_project("dead", "print('never')\n");
    let error = match builder.run(&root) {
        Ok(_) => panic!("a dead server cannot run"),
        Err(error) => error,
    };
    assert!(!error.to_string().is_empty());
}

#[tokio::test]
async fn dropping_the_builder_stops_the_server_process() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, dir) = server("drop").await;
    assert!(builder.alive());
    drop(builder);
    assert!(!std::path::Path::new(&dir).join("warm.sock").exists());
}

/// The agent's fast path: the client script streams a warm run's output
/// and exits with its code, and falls back to a plain run (same output,
/// same exit) when no server is live.
#[tokio::test]
async fn the_client_runs_warm_and_falls_back_cold() {
    use std::process::Command;

    let _lock = ENV_LOCK.lock().await;
    let (builder, dir) = server("client").await;
    let client = dir.join("cad_warm_model.py");
    let warm = tmp_project(
        "client",
        "import sys\nprint('via stdout')\nprint('via stderr', file=sys.stderr)\n",
    );

    let output = Command::new("python3")
        .arg(&client)
        .current_dir(&warm)
        .env("CAD_STUDIO_WARM_DIR", &dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "warm run exits 0");
    assert!(String::from_utf8_lossy(&output.stdout).contains("via stdout"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("via stderr"));

    // cold fallback: a dead socket dir must behave like a plain run
    let cold = tmp_project("client-cold", "print('plain run')\n");
    let output = Command::new("python3")
        .arg(&client)
        .current_dir(&cold)
        .env("CAD_STUDIO_WARM_DIR", dir.join("nowhere"))
        .output()
        .unwrap();
    assert!(output.status.success(), "fallback exits 0");
    assert!(String::from_utf8_lossy(&output.stdout).contains("plain run"));

    // failure propagation through the warm path
    let failing = tmp_project("client-fail", "import sys\nsys.exit(3)\n");
    let output = Command::new("python3")
        .arg(&client)
        .current_dir(&failing)
        .env("CAD_STUDIO_WARM_DIR", &dir)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(3),
        "the child's exit code travels"
    );
    drop(builder);
}

/// Run the client from `root` with `args` and optional stdin; returns the
/// output and the client's pid (a cold run execs in place, so a script
/// whose parent is the test ran cold; a warm one is the server's child).
fn run_client(
    client: &std::path::Path,
    root: &std::path::Path,
    warm_dir: &std::path::Path,
    args: &[&str],
    stdin: Option<&str>,
) -> (std::process::Output, u32) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("python3")
        .arg(client)
        .args(args)
        .current_dir(root)
        .env("CAD_STUDIO_WARM_DIR", warm_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let mut input = child.stdin.take().unwrap();
    input.write_all(stdin.unwrap_or("").as_bytes()).unwrap();
    drop(input);
    (child.wait_with_output().unwrap(), pid)
}

/// Check scripts ride the warm path too: a script file with arguments, or
/// a script on stdin (`-`), runs as `python <script> <args>` would — same
/// argv, the script's directory (or '' for stdin) first on sys.path so
/// `import model` works — and falls back cold the same way.
#[tokio::test]
async fn the_client_runs_check_scripts_and_stdin_warm_and_cold() {
    let _lock = ENV_LOCK.lock().await;
    let (builder, dir) = server("scripts").await;
    let client = dir.join("cad_warm_model.py");
    let project = tmp_project(
        "scripts",
        "VALUE = 41\nif __name__ == '__main__':\n    print('model ran')\n",
    );
    let report = "import os, sys, model\n\
                  print('argv', sys.argv)\n\
                  print('path0', repr(sys.path[0]))\n\
                  print('value', model.VALUE + 1)\n\
                  print('parent', os.getppid())\n";
    std::fs::write(project.join("check.py"), report).unwrap();
    let path0 = format!(
        "path0 {:?}",
        project.canonicalize().unwrap().display().to_string()
    )
    .replace('"', "'");

    for (warm_dir, warm) in [(dir.clone(), true), (dir.join("nowhere"), false)] {
        let (output, pid) = run_client(
            &client,
            &project,
            &warm_dir,
            &["check.py", "a", "b c"],
            None,
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "script run exits 0 (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains("argv ['check.py', 'a', 'b c']"),
            "argv (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains(&path0),
            "script dir on sys.path (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains("value 42"),
            "import model works (warm={warm}): {stdout}"
        );
        assert!(
            !stdout.contains("model ran"),
            "model's main block stays off (warm={warm})"
        );
        let parent = format!("parent {}", std::process::id());
        assert_eq!(
            !stdout.contains(&parent),
            warm,
            "warm={warm} ran where expected: {stdout} (client {pid})"
        );

        let (output, _) = run_client(&client, &project, &warm_dir, &["-", "x"], Some(report));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "stdin run exits 0 (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains("argv ['-', 'x']"),
            "stdin argv (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains("path0 ''"),
            "stdin puts '' on sys.path (warm={warm}): {stdout}"
        );
        assert!(
            stdout.contains("value 42"),
            "stdin imports model (warm={warm}): {stdout}"
        );
        assert_eq!(
            !stdout.contains(&parent),
            warm,
            "stdin warm={warm}: {stdout}"
        );

        let (output, _) = run_client(
            &client,
            &project,
            &warm_dir,
            &["-"],
            Some("raise ValueError('boom')\n"),
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "a raising stdin script exits 1 (warm={warm})"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("ValueError: boom"),
            "traceback on stderr (warm={warm})"
        );
    }

    // the bare form still runs model.py, with the project first on sys.path
    std::fs::write(
        project.join("model.py"),
        "import sys\nprint('path0', repr(sys.path[0]))\n",
    )
    .unwrap();
    let (output, _) = run_client(&client, &project, &dir, &[], None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(&path0),
        "model.py sees its own dir first: {stdout}"
    );
    drop(builder);
}

/// The server started as the app does it, with the app's end of the hold.
fn held_server(tag: &str) -> (std::process::Child, std::os::unix::net::UnixStream, PathBuf) {
    use std::io::{BufRead, BufReader, Write};
    let dir = std::env::temp_dir().join(format!("cad-warm-hold-{tag}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("warm.sock");
    let mut server = std::process::Command::new(system_python())
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/python/warm_server.py"
        ))
        .arg(&socket)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "READY");
    let mut hold = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    hold.write_all(b"HOLD\n").unwrap();
    (server, hold, socket)
}

fn ended(server: &mut std::process::Child) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if server.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = server.kill();
    let _ = server.wait();
    false
}

#[test]
fn the_server_ends_with_the_app_that_holds_it() {
    let (mut server, hold, _) = held_server("idle");
    std::thread::sleep(Duration::from_millis(300));
    assert!(server.try_wait().unwrap().is_none(), "it runs while held");
    drop(hold);
    assert!(ended(&mut server));
}

#[test]
fn a_build_under_way_ends_with_the_app_too() {
    use std::io::{BufRead, BufReader, Write};
    let (mut server, hold, socket) = held_server("busy");
    let root = tmp_project("busy", "import time\ntime.sleep(60)\n");
    let mut run = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    writeln!(run, "RUN {}", root.display()).unwrap();
    let mut line = String::new();
    BufReader::new(run).read_line(&mut line).unwrap();
    let build = line.trim().strip_prefix("P ").unwrap().to_string();
    drop(hold);
    assert!(ended(&mut server));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let gone = || match std::fs::read_to_string(format!("/proc/{build}/stat")) {
        Ok(stat) => stat.contains(") Z "),
        Err(_) => true,
    };
    while !gone() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(gone(), "the build outlived the app");
}
