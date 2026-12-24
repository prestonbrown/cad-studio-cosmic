"""cad-studio warm builder server (engine/src/python/warm.rs embeds me).

Keeps build123d and matplotlib imported once, then forks per build so the
child inherits the warmed modules copy-on-write and model.py starts paying
only geometry, not imports.

Protocol (all records newline-terminated text on one stream socket):
  app  -> "RUN <project_root>\n"   run model.py, or
  app  -> "EXEC <json>\n"          {"root", "argv", "source"?}: run argv as
                                   `python <argv...>` would, reading the
                                   script from "source" when argv[0] is "-"
  srv  -> "P <child pid>\n"
  srv  -> "O <line>\n"  for every model.py stdout line
  srv  -> "E <line>\n"  for every model.py stderr line
  srv  -> "X <waitpid status>\n"   (the raw 16-bit wait status)

  app  -> "HOLD\n"                 kept open for as long as the app runs: the
                                   server ends with it, however the app went

argv: warm_server.py <socket path> [module ...] — the app passes build123d
and matplotlib; tests pass nothing (a bare interpreter still speaks the
protocol, so the fork/pipe machinery is testable without the venv).
"""
import json
import os
import runpy
import select
import signal
import socket
import sys
import threading

socket_path = sys.argv[1]

for name in sys.argv[2:]:
    __import__(name)
if "matplotlib" in sys.argv[2:]:
    import matplotlib
    matplotlib.use("Agg")

# The projection cache (cad_projection_cache.py beside this script), when
# the app names a cache directory: installed here, every fork inherits it.
# Loaded by path so this directory never lands on model.py's sys.path; a
# failure is reported on stdout, because stderr before READY means the
# server failed to start.
cache_dir = os.environ.get("CAD_STUDIO_PROJECTION_CACHE")
if cache_dir and "build123d" in sys.argv[2:]:
    try:
        import importlib.util
        here = os.path.dirname(os.path.abspath(__file__))
        spec = importlib.util.spec_from_file_location(
            "cad_projection_cache", os.path.join(here, "cad_projection_cache.py"))
        cache = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cache)
        cache.install_build123d(cache_dir)
    except Exception as exc:
        print(f"projection cache off: {exc!r}", flush=True)

srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(socket_path)
srv.listen(1)
# The app connects as soon as it reads this line, so the socket must already accept.
print("READY", flush=True)


def pump(conn, lock, fd, tag):
    """Forward one child pipe's lines to the socket, each tagged."""
    with os.fdopen(fd, "rb", closefd=True) as pipe:
        for chunk in pipe:  # buffered iteration yields newline-ended lines
            record = tag + b" " + chunk
            if not record.endswith(b"\n"):
                record += b"\n"  # a final line without its newline
            with lock:
                conn.sendall(record)


def released(hold):
    """Whether the app at the other end of `hold` is gone."""
    if hold is None or not select.select([hold], [], [], 0)[0]:
        return False
    try:
        return not hold.recv(64)
    except OSError:
        return True


hold = None
while True:
    try:
        ready, _, _ = select.select([srv] if hold is None else [srv, hold], [], [])
        if hold in ready and released(hold):
            break
        if srv not in ready:
            continue
        conn, _ = srv.accept()
    except OSError:
        break  # socket torn down
    with conn:
        request = b""
        while not request.endswith(b"\n"):
            chunk = conn.recv(4096)
            if not chunk:
                request = None
                break
            request += chunk
        if request == b"HOLD\n":
            hold = conn.dup()
            continue
        if request and request.startswith(b"RUN "):
            root, argv, source = request[4:].strip().decode(), ["model.py"], None
        elif request and request.startswith(b"EXEC "):
            try:
                job = json.loads(request[5:])
                root, argv, source = job["root"], list(job["argv"]), job.get("source")
            except (ValueError, KeyError, TypeError):
                continue
        else:
            continue

        out_read, out_write = os.pipe()
        err_read, err_write = os.pipe()
        pid = os.fork()
        if pid == 0:
            # child: run the script fresh, writing to the pipes the parent
            # pumps. Never returns to the accept loop.
            os.close(out_read)
            os.close(err_read)
            srv.close()
            conn.close()
            if hold is not None:
                hold.close()
            os.dup2(out_write, 1)
            os.dup2(err_write, 2)
            # an ignored disposition would survive from the app; the build
            # cancel path needs default signal behavior (processes.rs rule)
            for sig in (signal.SIGINT, signal.SIGQUIT, signal.SIGTERM):
                signal.signal(sig, signal.SIG_DFL)
            code = 1
            try:
                os.chdir(root)
                sys.argv = argv
                if source is not None:
                    sys.path[0] = ""
                    exec(compile(source, "<stdin>", "exec"), {"__name__": "__main__"})
                else:
                    sys.path[0] = os.path.dirname(os.path.abspath(argv[0]))
                    runpy.run_path(argv[0], run_name="__main__")
                code = 0
            except SystemExit as exit_exc:
                code = exit_exc.code if isinstance(exit_exc.code, int) else 0
            except BaseException:
                import traceback
                traceback.print_exc()
            finally:
                sys.stdout.flush()
                sys.stderr.flush()
            os._exit(code)

        os.close(out_write)
        os.close(err_write)
        conn.sendall(b"P %d\n" % pid)
        lock = threading.Lock()
        readers = [
            threading.Thread(target=pump, args=(conn, lock, out_read, b"O")),
            threading.Thread(target=pump, args=(conn, lock, err_read, b"E")),
        ]
        for reader in readers:
            reader.start()
        for reader in readers:
            while reader.is_alive():
                reader.join(0.5)
                if released(hold):
                    os.kill(pid, signal.SIGTERM)
                    os._exit(0)
        _, status = os.waitpid(pid, 0)
        conn.sendall(b"X %d\n" % status)
