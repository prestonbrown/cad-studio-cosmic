"""cad-studio projection cache (engine/src/python/warm.rs embeds me).

Hidden-line projection (build123d `project_to_viewport`, OCCT HLRBRep_Algo)
is a pure function of the shape and the viewport, and the most expensive
step of a technical drawing: about a second per view on a real part, and a
model.py re-projects every view on every run. The warm server installs this
cache once, so every forked build looks a projection up by the shape's
fingerprint (its BRep bytes, without triangulation) before computing it.

Entries are pickled (visible, hidden) edge lists under
`<cache dir>/<key[:2]>/<key>.pkl`, written atomically; a hit refreshes the
entry's mtime and pruning drops the least recently used entries once the
cache outgrows its budget. Every failure inside the cache (a shape that
will not serialize, an unreadable entry, a full disk) falls through to the
real projection: the cache can make a run faster, never different or
broken.
"""
import hashlib
import io
import os
import pickle

# Bump when the entry layout changes, so old entries stop matching.
FORMAT = 1

# Prune to PRUNE_TO once the cache holds more than MAX_BYTES.
MAX_BYTES = 512 * 1024 * 1024
PRUNE_TO = 384 * 1024 * 1024

stats = {"hits": 0, "misses": 0}


def _canonical(value):
    """A viewport argument as plain floats, whatever vector type it came in."""
    if value is None:
        return None
    if isinstance(value, (int, float)):
        return float(value)
    try:
        return tuple(float(c) for c in value)
    except TypeError:
        return tuple(float(getattr(value, axis)) for axis in ("X", "Y", "Z"))


def entry_key(salt, fingerprint, viewport_origin, viewport_up, look_at, focus):
    """The cache key of one projection: shape fingerprint plus viewport."""
    h = hashlib.sha256()
    h.update(f"{FORMAT}|{salt}|".encode())
    h.update(fingerprint)
    viewport = (_canonical(viewport_origin), _canonical(viewport_up),
                _canonical(look_at), _canonical(focus))
    h.update(repr(viewport).encode())
    return h.hexdigest()


def prune(cache_dir, max_bytes=MAX_BYTES, prune_to=PRUNE_TO):
    """Drop least recently used entries until the cache fits its budget."""
    entries = []
    total = 0
    for parent, _, names in os.walk(cache_dir):
        for name in names:
            path = os.path.join(parent, name)
            try:
                st = os.stat(path)
            except OSError:
                continue
            entries.append((st.st_mtime, st.st_size, path))
            total += st.st_size
    if total <= max_bytes:
        return
    entries.sort()
    for _, size, path in entries:
        if total <= prune_to:
            break
        try:
            os.remove(path)
            total -= size
        except OSError:
            pass


def install(cls, cache_dir, fingerprint, salt=""):
    """Wrap `cls.project_to_viewport` with the cache.

    `fingerprint(shape) -> bytes` identifies a shape's geometry and
    placement; `salt` separates entries made by different library versions.
    """
    original = cls.project_to_viewport

    def project_to_viewport(self, viewport_origin, viewport_up=(0, 0, 1),
                            look_at=None, focus=None):
        def compute():
            return original(self, viewport_origin, viewport_up, look_at, focus)

        try:
            key = entry_key(salt, fingerprint(self), viewport_origin,
                            viewport_up, look_at, focus)
        except Exception:
            return compute()
        path = os.path.join(cache_dir, key[:2], key + ".pkl")
        try:
            with open(path, "rb") as f:
                result = pickle.load(f)
            os.utime(path)
            stats["hits"] += 1
            return result
        except FileNotFoundError:
            pass
        except Exception:
            try:
                os.remove(path)
            except OSError:
                pass
        stats["misses"] += 1
        result = compute()
        try:
            os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
            tmp = f"{path}.{os.getpid()}.tmp"
            with open(tmp, "wb") as f:
                pickle.dump(result, f, protocol=pickle.HIGHEST_PROTOCOL)
            os.replace(tmp, path)
        except Exception:
            pass
        return result

    project_to_viewport.__doc__ = original.__doc__
    cls.project_to_viewport = project_to_viewport
    return original


def install_build123d(cache_dir):
    """Install the cache on build123d, where every shape type projects."""
    import build123d
    from build123d.topology.one_d import Mixin1D
    from OCP.BinTools import BinTools, BinTools_FormatVersion

    version = BinTools_FormatVersion.BinTools_FormatVersion_CURRENT

    def fingerprint(shape):
        stream = io.BytesIO()
        BinTools.Write_s(shape.wrapped, stream, False, False, version)
        return stream.getvalue()

    os.makedirs(cache_dir, mode=0o700, exist_ok=True)
    prune(cache_dir)
    install(Mixin1D, cache_dir, fingerprint, salt=build123d.__version__)
