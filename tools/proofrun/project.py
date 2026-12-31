"""The generated project and the exact, shared briefs. Original work, CC0-1.0."""
import json

# The lending desk feeds one JSON request to one module. Each ticket is independent.
SPECS = {
    "labels": """Clean a batch of donated tools. Each input row is [asset, description].
Strip ASCII spaces and hyphens anywhere in asset, uppercase ASCII letters and require
two ASCII letters followed by four ASCII digits. Collapse runs of Unicode whitespace
in description to single spaces, trimming both ends. Reject an empty description.
Merge repeats with identical cleaned descriptions. If one asset has several valid
descriptions, reject ALL its otherwise valid rows. Return [accepted, rejected],
accepted as [asset, description] pairs sorted by asset, rejected as sorted 0-based
input positions. A malformed row never poisons a valid one.""",

    "charges": """Invoice late returns. Input is [closed_dates, loans]. Each loan is
[member, due, returned, rate_in_cents]. Dates are valid ISO YYYY-MM-DD. Bill for
weekdays strictly after due through returned inclusive, excluding all closed dates.
The first billable day of each loan is free. Cap each member's total charges at
500 cents PER CALENDAR MONTH of the billed day, across loans. Return sorted
[member, YYYY-MM, cents] rows, omitting zero totals. Rates are nonnegative.
A return can precede its due date. No span exceeds 730 days.""",

    "stock": """Calculate stock alerts from [starting_stock, minimum, events, end].
Each event is [integer_time, signed_change]. Combine simultaneous events before
checking stock. Return maximal half-open intervals in [0,end) where stock is
strictly below minimum. Each row is [start, stop, lowest_stock_in_interval].
Apply negative-time events to opening stock, ignore events at or after end.
end is nonnegative. Handle 100000 events and times up to 10**12 without
iterating over ticks. Report in chronological order.""",

    "holds": """Replay ordered desk actions. [\"join\",person,tool] queues once per
pair. [\"cancel\",person,tool] removes a pending request only. [\"offer\",tool]
gives that copy to the oldest still waiting person who holds NO loan for any
tool. Skip ineligible people WITHOUT losing their place. A successful offer
consumes that request. A failed offer expires. [\"return\",person] clears a
loan, if any. A borrower may queue again. Return [awards, waiting] as lists of
[person,tool] in award order and surviving original join order respectively.
A rejoin after cancellation goes to the back. At most 2000 actions.""",

    "reserve": """Select bookings for a single workshop bay. Input rows are
[id, start, end, value]. Unique string ids, integer times start < end, signed
integer values. Jobs touching at an endpoint are compatible. Maximize total
value, then maximize count, then choose the lexicographically smallest list
of ids IN CHRONOLOGICAL ORDER. Return [value, ids]. The empty schedule is
allowed. Up to 800 unsorted requests. Avoid exponential search.""",

    "kits": """Allocate the last spare parts across repair kits. Input is
[available_parts, requests]. Each request is [kit_id, options], a unique
string id and a list of acceptable part names. Assign at most one part per
kit, using each available copy at most once. Duplicates in stock are copies,
duplicates in options have no effect. First maximize the number filled, then
choose the lexicographically smallest list of [kit_id, part] pairs sorted by
kit_id. Omit unfilled kits. Up to 50 kits and 50 copies. A local greedy
choice can strand kits. Avoid exponential search.""",
}

EXAMPLES = {
    "labels": ([["ab-0101", " saw "], ["bad", "drill"]], [[["AB0101", "saw"]], [1]]),
    "charges": ([[], [["Jo", "2024-05-06", "2024-05-09", 60]]], [["Jo", "2024-05", 120]]),
    "stock": ([3, 2, [[2, -2], [8, 1]], 10], [[2, 8, 1]]),
    "holds": ([["join", "A", "saw"], ["offer", "saw"]], [[["A", "saw"]], []]),
    "reserve": ([["a", 1, 3, 2], ["b", 2, 4, 3]], [3, ["b"]]),
    "kits": ([["nut"], [["A", ["nut"]], ["B", ["bolt"]]]], [["A", "nut"]]),
}

README = """# Toolroom

A community workshop lends tools and books its repair bay. Run a module
with one JSON request on standard input. It returns one JSON answer.
Names and dates are strings. All inputs have the specified shape and types.
Orders are case-sensitive Unicode code point orders unless stated otherwise.
Only Python 3.11 standard library modules are available. Each module stands alone.

This original starter project and its examples are dedicated to the public
domain under CC0-1.0.
"""

CHECK = """import importlib, json, sys
name = sys.argv[1]
request, expected = json.load(open('examples.json'))[name]
actual = importlib.import_module(name).solve(request)
assert actual == expected, (actual, expected)
print('ok')
"""

STUB = """import json, sys

def solve(request):
    raise NotImplementedError

if __name__ == '__main__':
    print(json.dumps(solve(json.load(sys.stdin))))
"""


def brief(name):
    return f"""TIER: T2
GOAL: Implement solve(request) in {name}.py for Toolroom. {SPECS[name]}
ENTRIES: {name}.py
CHECKS: python3 -B check.py {name} and your own edge cases.
LIMITS: Edit only {name}.py. Preserve the JSON interface. Use the Python standard
library only. Do not use the network. Commit once per solution or repair.
REPORT: State the checks and your commit id.
"""


def seed(repo):
    repo.mkdir(exist_ok=True)
    for name in SPECS:
        (repo / (name + ".py")).write_text(STUB)
    (repo / "README.md").write_text(README)
    (repo / "examples.json").write_text(json.dumps(EXAMPLES, sort_keys=True) + "\n")
    (repo / "check.py").write_text(CHECK)
