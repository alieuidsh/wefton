"""Private cases. Only the controller knows expected answers."""
import itertools
import json
import random
from project import EXAMPLES


def cases(name):
    yield EXAMPLES[name]
    if name == "labels":
        yield [], [[], []]
        yield [[" A-b0 123 ", " x "], ["ab0123", "x"], ["Ab0123", "y"],
               ["Zz5432", "a\t\nb"], ["ab1234", "  "], ["ab1234", "d"],
               ["ß1234", "x"], ["xy０００１", "z"], ["zz-5432", " a b "]], [
                   [["AB1234", "d"], ["ZZ5432", "a b"]], [0, 1, 2, 4, 6, 7]]
        yield [["a12345", "x"], ["ab-1234", "x"], ["ab1234", "X"]], [[], [0, 1, 2]]
    elif name == "charges":
        yield [["2024-03-01", "2024-03-01"], [
            ["z", "2024-02-27", "2024-03-05", 220],
            ["a", "2024-03-01", "2024-03-05", 25],
            ["z", "2024-03-01", "2024-03-05", 99],
            ["a", "2024-03-12", "2024-03-01", 600]]], [
                ["a", "2024-03", 25], ["z", "2024-02", 220], ["z", "2024-03", 500]]
        yield [[], [["x", "2020-12-29", "2021-01-04", 700],
                    ["y", "2020-12-28", "2021-01-03", 0]]], [
                        ["x", "2020-12", 500], ["x", "2021-01", 500]]
        yield [[], [["b", "2024-05-10", "2024-05-13", 1]]], []
    elif name == "stock":
        yield [0, 1, [], 0], []
        yield [5, 3, [[7, 2], [-5, -3], [7, -2], [8, -1], [10, 2], [11, -2],
                      [12, 1], [10**12, 88]], 10**12], [[0, 10, 1], [11, 10**12, 1]]
        yield [0, 1, [[0, 1], [1, -1], [3, 3], [2, -2]], 4], [[1, 3, -2]]
    elif name == "holds":
        yield [], [[], []]
        yield [["join", "x", "a"], ["join", "x", "b"], ["join", "x", "b"],
               ["offer", "a"], ["join", "y", "b"], ["offer", "b"],
               ["join", "z", "b"], ["offer", "b"], ["return", "x"],
               ["offer", "b"], ["offer", "a"], ["join", "x", "a"]], [
                   [["x", "a"], ["y", "b"], ["z", "b"], ["x", "b"]], [["x", "a"]]]
        yield [["join", "z", "b"], ["join", "a", "b"], ["cancel", "z", "b"],
               ["join", "z", "b"], ["offer", "b"], ["join", "q", "a"]], [
                   [["a", "b"]], [["z", "b"], ["q", "a"]]]
    elif name == "reserve":
        yield [["b", 0, 1, 1], ["a", 0, 2, 2], ["c", 1, 2, 1], ["d", 2, 3, 0]], [
            2, ["b", "c", "d"]]
        yield [[str(i), i, i+1, 1] for i in reversed(range(800))], [
            800, [str(i) for i in range(800)]]
        # Independent exhaustive oracle on overlapping and tied small instances.
        rng = random.Random(1729)
        for _ in range(12):
            jobs = [[k, t, t+rng.randint(1, 4), rng.randint(-1, 2)]
                    for k in "gxwaqbd" for t in [rng.randint(-3, 3)]]
            best = min((-sum(j[3] for j in group), -len(group), [j[0] for j in group])
                       for count in range(8)
                       for group in itertools.combinations(sorted(jobs, key=lambda j: j[1]), count)
                       if all(a[2] <= b[1] for a, b in zip(group, group[1:])))
            yield jobs, [-best[0], best[2]]
    else:
        yield [["a", "b", "a"], [["D", ["b"]], ["B", ["a"]], ["C", ["a"]],
                                 ["A", ["a", "b", "a"]]]], [["A", "a"], ["B", "a"], ["D", "b"]]
        yield [["a", "b"], [["A", ["a", "b"]], ["B", ["a"]]]], [["A", "b"], ["B", "a"]]
        parts = [f"p{i:02}" for i in range(50)]
        yield [parts, [[p, parts[::-1]] for p in parts]], [[p, p] for p in parts]
        rng = random.Random(355)
        for _ in range(10):
            stock = rng.choices("abcz", k=4)
            req = [[k, rng.sample("abc", rng.randrange(4))] for k in "ebadc"]
            candidates = ([[k, p] for (k, _), p in zip(sorted(req), picks) if p]
                          for picks in itertools.product(*[[""]+opts for _, opts in sorted(req)])
                          if all(picks.count(p) <= stock.count(p) for p in "abc"))
            yield [stock, req], min(candidates, key=lambda x: (-len(x), x))


def grade(name, source, run):
    # No repository, controller, other cases or expected outputs mounted.
    cmd = ["bwrap", "--unshare-all", "--die-with-parent", "--new-session",
           "--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib",
           "--symlink", "usr/lib64", "/lib64", "--dev", "/dev", "--tmpfs", "/tmp",
           "/usr/bin/prlimit", "--nproc=8:8", "/usr/bin/python3", "-I", "-S", "-c", source]
    failed = []
    for i, (request, expected) in enumerate(cases(name)):
        try:
            rc, answer = run(cmd, stdin=json.dumps(request), seconds=4, isolated=True)
            if rc or json.dumps(json.loads(answer)) != json.dumps(expected):
                failed.append(i)
        except (ValueError, RecursionError, OSError, TimeoutError):
            failed.append(i)
        if len(failed) >= 3:
            break
    return {"passed": not failed, "failed": failed, "checked": i+1}
