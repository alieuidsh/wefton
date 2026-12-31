"""Derive every published number from the same event log."""
import json
from common import digest, read, save
from project import SPECS

METRICS = ["correct", "lost", "duplicated", "help_needed", "minutes"]
COST = ["turns", "input_tokens", "output_tokens", "plan_percent"]


def total(rows, key):
    values = [row.get(key) for row in rows.values()]
    return sum(values) if values and None not in values else None


def score(events):
    def entries(kind):
        return [e for e in events if e["event"] == kind]
    start = entries("start")[0]["at"]
    end = entries("end")[0]
    tasks = {}
    for name in SPECS:
        deliveries = [e["delivery"] for e in entries("settled") if e["name"] == name and e["delivery"]]
        grade = next((e for e in entries("grade") if e["name"] == name), {})
        tasks[name] = dict(correct=bool(deliveries and grade.get("passed")),
                           duplicate=len(deliveries)>1 or any(d["duplicate"] for d in deliveries),
                           lost=not deliveries, delivery=deliveries[-1] if deliveries else None,
                           grade=grade)
    usage = end["usage"]
    lost = sum(t["lost"] for t in tasks.values())
    faults = {k: len(entries(k)) for k in ("crash", "restart", "quota")}
    faults["quota_resumed"] = bool(entries("quota")) and all(
        any(e["name"] == q["name"] and e["at"]*1000 >= q["reset"] and e["delivery"]
            for e in entries("settled")) for q in entries("quota"))
    complete = (faults["crash"] == faults["restart"] == 1 and faults["quota_resumed"]
                and {e["name"] for e in entries("settled")} == set(SPECS)
                and not entries("aborted") and not entries("fault")
                and all(e["matched"] for e in entries("receipt"))
                and not any(t["grade"].get("error") for t in tasks.values())
                and all(d["delivery"].get("continued") is not False
                        for d in tasks.values() if d["delivery"]))
    return dict(tasks=tasks, correct=sum(t["correct"] for t in tasks.values()), lost=lost,
                duplicated=sum(t["duplicate"] for t in tasks.values()), help_needed=lost,
                minutes=round((end["at"]-start)/60, 3), by_vendor=usage, faults=faults,
                complete=complete, **{k: total(usage, k) for k in COST[:3]})


def regressions(a, b):
    worse = []
    def compare(x, y, keys, prefix=""):
        for k in keys:
            if x.get(k) is None or y.get(k) is None:
                continue
            if (x[k]<y[k] if k=="correct" else x[k]>y[k]):
                worse.append(prefix+{"correct":"tasks right","minutes":"elapsed time"}.get(k,k.replace("_"," ")))
    compare(a, b, METRICS+COST[:3])
    for vendor, stats in sorted(a["by_vendor"].items()):
        compare(stats, b["by_vendor"].get(vendor, {}), COST, vendor+" ")
    missed = [k for k in SPECS if b["tasks"][k]["correct"] and not a["tasks"][k]["correct"]]
    if missed:
        worse.append("missed "+", ".join(missed))
    return worse


def timeline(events):
    svg = ['<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 920 370">',
           '<rect width="920" height="370" fill="#fcfaf5"/>',
           '<g font-family="sans-serif" font-size="14" fill="#17273c">',
           '<text x="24" y="30" font-size="20">Unattended run · elapsed minutes per road</text>']
    clocks = {}
    for road in ("A","B"):
        rows = [e for e in events if e["road"] == road]
        clocks[road] = next(e["at"] for e in rows if e["event"] == "start")
    span = max([1]+[e["at"]-clocks[e["road"]] for e in events if e["event"] == "end"])
    for n in range(6):
        x = 130+150*n
        svg += [f'<path d="M{x} 56v260" stroke="#deded8"/>',
                f'<text x="{x}" y="52" text-anchor="middle">{span*n/300:.1f}</text>']
    for road,y in (("A",74),("B",206)):
        rows = [e for e in events if e["road"] == road]
        svg.append(f'<text x="22" y="{y}" font-weight="bold">{road}</text>')
        def x(at):
            return 130+750*max(0,min(1,(at-clocks[road])/span))
        for i,name in enumerate(SPECS):
            begin = next((e for e in rows if e.get("name")==name and e["event"]=="begin"), None)
            if not begin:
                continue
            stop = next((e for e in rows if e.get("name")==name and e["event"]=="settled"),
                        next(e for e in rows if e["event"]=="end"))
            ok = any(e.get("passed") and e["name"]==name for e in rows)
            left, width = x(begin["at"]), max(2, x(stop["at"])-x(begin["at"]))
            color = "#087568" if ok else "#b7482f"
            top = y+i*18
            svg += [f'<text x="45" y="{top}">{name}</text>',
                    f'<rect x="{left:.1f}" y="{top-10}" width="{width:.1f}" height="11" fill="{color}"/>']
            for e in rows:
                if e["event"] in ("crash","restart","quota") and begin["at"]<=e["at"]<=stop["at"]:
                    a=x(e["at"])
                    svg.append(f'<path stroke="#101828" stroke-width="3" d="M{a:.1f} {top-13}v17"><title>{e["event"]}</title></path>')
                    if e["event"]=="quota":
                        w=max(0,x(e["reset"]/1000)-a)
                        svg.append(f'<rect x="{a}" y="{top-9}" width="{w}" height="8" fill="#e9b647"/>')
    svg.append('<text x="24" y="348">Green passed · Red failed or lost · Black interruption · Gold quota wait</text></g></svg>')
    return "\n".join(svg)


def publish(public, plan, events):
    a,b = [score([e for e in events if e["road"] == r]) for r in ("A","B")]
    worse = regressions(a,b)
    complete = a["complete"] and b["complete"]
    hands = sum(e["event"]=="operator_resume" for e in events)
    result = {"A":a, "B":b, "operator_resumes":hands, "mode":plan["mode"],
              "complete":complete, "worse_for_wefton":worse,
              "plan_sha256":digest(read(public/"plan.json")), "log_sha256":digest(read(public/"log.jsonl"))}
    def show(x):
        return "not known" if x is None else str(x)
    def rank(s):
        return (-s["correct"], *(s[k] for k in METRICS[1:]))
    decision = "Tie" if rank(a)==rank(b) else ("A leads" if rank(a)<rank(b) else "B leads")
    if not complete or hands:
        decision = "Incomplete or assisted run. No winner"
    title = "Drill with stand-ins" if plan["mode"]=="drill" else "Live run"
    headline = ("Wefton did worse on "+", ".join(worse)+".") if worse else "No measured regression for wefton."
    if a["minutes"] > b["minutes"]:
        headline += f' It took {a["minutes"]:.2f} minutes against {b["minutes"]:.2f}.'
    if a["correct"] < b["correct"]:
        headline += f' It got {a["correct"]} right against {b["correct"]}.'
    lines = [f"# {title} · {decision}", "", headline, "",
             "Road A used wefton. Road B used plain CLI calls. Order was "+" then ".join(plan["order"])+".",
             "", "| Measure | A | B |", "|---|---:|---:|"]
    for k in METRICS+COST[:3]:
        lines.append(f'| {k.replace("_"," ").capitalize()} | {show(a[k])} | {show(b[k])} |')
    for vendor in ("openai.codex","meta.muse"):
        def row(r):
            return " / ".join(show(r["by_vendor"].get(vendor,{}).get(k)) for k in COST)
        lines.append(f"| {vendor} turns / in / out / weekly % | {row(a)} | {row(b)} |")
    lines += ["", "A task needed help if it had no reviewed delivery by the deadline.",
              f"Operator restarts of the recorder numbered {hands}. Missing counts stay unknown.",
              "Turns include interrupted calls. A repair after a failed review counts as the same task.", ""]
    for road,r in (("A",a),("B",b)):
        mistakes = [name for name,t in r["tasks"].items() if not t["correct"]]
        holds = sorted({e["source"] for e in events if e["road"]==road and e["event"]=="quota"})
        lines += [f'{road} missed {", ".join(mistakes) or "none"}. '
                  f'Quota source was {", ".join(holds) or "unobserved"}. '
                  f'Crash and restart counts were {r["faults"]["crash"]} and {r["faults"]["restart"]}.', ""]
    if plan["mode"]=="drill":
        lines.append("The rig uses Codex for both A seats and a 12-second quota. All costs are fictional.")
    else:
        lines.append("A stand-in refusal at handoff tests the waiting script. Only a vendor hold tests live quota recovery.")
    lines += ["", "[Rules and tasks](plan.json) · [Data](result.json) · [Event log](log.jsonl) · [Timeline](timeline.svg)"]
    save(public/"result.json", json.dumps(result, indent=2, sort_keys=True)+"\n")
    save(public/"timeline.svg", timeline(events))
    save(public/"RESULT.md", "\n".join(lines)+"\n")
    return complete
