"""Exercise projection_cache.py against a stand-in shape class.

argv: <projection_cache.py> <cache dir>. Exits non-zero with the failed
assertion on stderr; prints OK when every case holds.
"""
import importlib.util
import os
import sys
import time

spec = importlib.util.spec_from_file_location("projection_cache", sys.argv[1])
pc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pc)
cache_dir = sys.argv[2]


class Vec:
    def __init__(self, x, y, z):
        self.X, self.Y, self.Z = x, y, z


class Shape:
    computed = 0

    def __init__(self, geom):
        self.geom = geom

    def project_to_viewport(self, viewport_origin, viewport_up=(0, 0, 1),
                            look_at=None, focus=None):
        Shape.computed += 1
        return ([f"{self.geom}-visible", tuple(viewport_origin)], [f"{self.geom}-hidden"])


def fingerprint(shape):
    if shape.geom == "unserializable":
        raise RuntimeError("no BRep")
    return shape.geom.encode()


pc.install(Shape, cache_dir, fingerprint, salt="v1")

box = Shape("box")
first = box.project_to_viewport((0, -100, 0))
assert Shape.computed == 1, "a first projection computes"
again = Shape("box").project_to_viewport((0, -100, 0))
assert Shape.computed == 1, "the same geometry and viewport is a hit"
assert again == first, "a hit returns what the computation returned"

Shape("box").project_to_viewport(Vec(0, -100, 0), (0.0, 0.0, 1.0))
assert Shape.computed == 1, "vector types and int/float spellings share a key"

Shape("box").project_to_viewport((100, 0, 0))
assert Shape.computed == 2, "another viewport computes"
Shape("cyl").project_to_viewport((0, -100, 0))
assert Shape.computed == 3, "other geometry computes"

Shape("unserializable").project_to_viewport((0, -100, 0))
Shape("unserializable").project_to_viewport((0, -100, 0))
assert Shape.computed == 5, "a shape that will not fingerprint always computes"

# a corrupt entry is recomputed and rewritten, not returned or raised
key = pc.entry_key("v1", b"box", (0, -100, 0), (0, 0, 1), None, None)
path = os.path.join(cache_dir, key[:2], key + ".pkl")
with open(path, "wb") as f:
    f.write(b"not a pickle")
assert Shape("box").project_to_viewport((0, -100, 0)) == first
assert Shape.computed == 6, "a corrupt entry recomputes"
Shape("box").project_to_viewport((0, -100, 0))
assert Shape.computed == 6, "the recomputed entry is cached again"

# another salt (library version) never reads this version's entries
class Newer:
    computed = 0

    def __init__(self, geom):
        self.geom = geom

    def project_to_viewport(self, viewport_origin, viewport_up=(0, 0, 1),
                            look_at=None, focus=None):
        Newer.computed += 1
        return (["newer"], [])


pc.install(Newer, cache_dir, fingerprint, salt="v2")
Newer("box").project_to_viewport((0, -100, 0))
assert Newer.computed == 1, "a new salt misses"

# pruning drops the least recently used entries first
entries = sorted(
    os.path.join(p, n) for p, _, ns in os.walk(cache_dir) for n in ns)
now = time.time()
for age, path in enumerate(entries):
    os.utime(path, (now - 1000 + age, now - 1000 + age))
newest = entries[-1]
size = sum(os.path.getsize(p) for p in entries)
pc.prune(cache_dir, max_bytes=size - 1, prune_to=os.path.getsize(newest))
left = [os.path.join(p, n) for p, _, ns in os.walk(cache_dir) for n in ns]
assert left == [newest], f"only the newest entry survives: {left}"

print("OK")
