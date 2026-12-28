#!/usr/bin/env python3
"""Between which merges a red timing of main began (change `name-the-red-range`).

red-range.py REPO RUN XTASK METRICS: Markdown for the timing-gate issue. For
each of METRICS (`regression: <name>;…`, as bench.yml names them) it looks
for the last finished run on the same runner class that had it within its
limit, in the stored `bench-results`, and lists the merges from there to the
first red run after it. For `most boots over the limit: <name>;…` it says
which were so in the class's run before too. XTASK judges every run, by this checkout's baseline.
"""
import json
import math
import pathlib
import re
import subprocess
import sys
import tempfile

RUNS = 100  # finished or cancelled runs looked at, the newest first
BEFORE = 5  # runs of the class shown from before the range
SHOWN = 100  # commits listed per range


def value(results, metric):
    """Its median, over the VMMs together (geometric mean); None: not measured."""
    name, _, key = metric.partition("/")
    found = [
        # What the gate compares (`Metric::gated`).
        min(m.get("boots") or [m["median"]])
        for m in results["metrics"]
        if m["name"] == name and m["median"] > 0
        and (key == f"{m['guest']}/{m['vmm']}" if key else m["guest"] == "rhizo")
    ]
    return math.exp(sum(map(math.log, found)) / len(found)) if found else None


def klass(results):
    return (results.get("runner") or {}).get("class")


def search(metric, runs, results, failing):
    """What the runs before `runs[0]`, newest first, say of `metric`."""
    mine = klass(results(runs[0]["id"]))
    seen = {"good": None, "red": [], "own": [], "others": {}, "lost": 0, "cancelled": 0}
    before = 0
    for run in runs:
        # The run that reports has no conclusion yet.
        if run is not runs[0] and run["conclusion"] not in ("success", "failure"):
            seen["cancelled"] += not seen["good"]
            continue
        r = results(run["id"])
        if seen["good"]:
            # Past the range only what this class read is of use.
            if r and klass(r) == mine and value(r, metric):
                seen["own"].insert(0, (run, value(r, metric)))
                before += 1
            if before == BEFORE:
                break
            continue
        red = {metric} if run is runs[0] else r and failing(run["id"])
        if red is None:
            seen["lost"] += 1
            continue
        v = value(r, metric)
        if v is None:
            continue
        if klass(r) != mine:
            seen["others"].setdefault(klass(r), []).insert(0, (run, v))
            continue
        seen["own"].insert(0, (run, v))
        if metric in red:
            seen["red"].append(run)
        else:
            seen["good"] = run
    return mine, seen


def readings(values):
    return ", ".join(f"`{run['sha'][:7]}` {v:.4g}" for run, v in values)


def report(runs, metrics, results, failing, commits):
    if not results(runs[0]["id"]):
        return "The results of this run are missing: no range to name.\n"
    ranges = {}
    for metric in metrics:
        mine, seen = search(metric, runs, results, failing)
        good, red = seen["good"], seen["red"] or runs[:1]
        line = f"- `{metric}`: "
        if good:
            line += f"within its limit last on `{good['sha'][:7]}` ({good['at']}); "
            line += f"{len(red)} finished runs in a row over it, the first on `{red[-1]['sha'][:7]}`"
        elif len(red) > 1:
            line += f"over it in all {len(red)} finished runs on this class since {red[-1]['at']}"
        else:
            line += f"no earlier finished run on this class since {runs[-1]['at']}"
        line += f". Passed over: {seen['cancelled']} cancelled runs, "
        line += f"{seen['lost']} whose results are missing or expired."
        if len(seen["own"]) > 1:
            line += f"\n  - this class read: {readings(seen['own'])}"
        for other, values in sorted(seen["others"].items(), key=str):
            if good and len(values) > 1:
                line += f"\n  - `{other}`: {readings(values)}"
        span = (good["sha"], red[-1]["sha"]) if good else None
        ranges.setdefault(span, []).append(line)
    out = [f"Runner class `{mine}`, judged by the baseline of this run's commit. "
           "Below a metric, what the finished runs read, the oldest first. A figure close to its "
           "limit crosses it by chance: when the values step before the range, so does the cause.\n"]
    for span, lines in ranges.items():
        out += lines
        if span:
            count, listed = commits(*span)
            out.append(f"\nThe {count} merges after `{span[0][:7]}` up to `{span[1][:7]}`:\n")
            out += [f"- {c}" for c in listed[:SHOWN]]
            if count > SHOWN:
                out.append(f"- and {count - SHOWN} more, later than these")
        out.append("")
    return "\n".join(out)


def slow_boots(runs, metrics, results, slow):
    """The metrics most boots of which were over the limit in this run and in
    the class's one before it: the gate, on the lowest boot, may be green."""
    mine = klass(results(runs[0]["id"]) or {})
    for run in runs[1:]:
        r = results(run["id"]) if run["conclusion"] in ("success", "failure") else None
        if r and klass(r) == mine:
            both = [m for m in metrics if m in (slow(run["id"]) or ())]
            return "".join(
                f"- `{m}`: most boots over the limit on `{run['sha'][:7]}` and on "
                f"`{runs[0]['sha'][:7]}`, two finished runs in a row of class `{mine}`\n"
                for m in both
            )
    return ""


def gh(*args, **kwargs):
    return subprocess.run(["gh", "api", *args], check=True, capture_output=True, **kwargs).stdout


def main(repo, run_id, xtask, metrics):
    listed = json.loads(gh(f"repos/{repo}/actions/workflows/bench.yml/runs?branch=main&per_page={RUNS}"))
    runs = [
        {"id": r["id"], "sha": r["head_sha"], "conclusion": r["conclusion"], "at": r["created_at"][:16]}
        for r in listed["workflow_runs"]
    ]
    # This run is not finished while its report is written.
    at = [r["id"] for r in runs].index(int(run_id))
    runs = [r for r in runs[at:] if r["conclusion"] or r["id"] == int(run_id)]
    files = pathlib.Path(tempfile.mkdtemp())
    known, judged = {}, {}

    def results(run):
        if run not in known:
            known[run] = None
            of = json.loads(gh(f"repos/{repo}/actions/runs/{run}/artifacts?name=bench-results"))
            for a in of["artifacts"][:1]:
                if not a["expired"]:
                    file = files / f"{run}.zip"
                    file.write_bytes(gh(f"repos/{repo}/actions/artifacts/{a['id']}/zip"))
                    text = subprocess.run(["unzip", "-p", file], check=True, capture_output=True).stdout
                    (files / f"{run}.json").write_bytes(text)
                    known[run] = json.loads(text)
        return known[run]

    def judge(run):
        if run not in judged:
            gate = [xtask, "--arch", "x86_64", "bench", "--env", "ci", "--check", "--from", files / f"{run}.json"]
            done = subprocess.run(gate, capture_output=True, text=True)
            text = done.stdout + done.stderr
            # Without this line the gate did not get to the timings.
            ran = "runner class" in text
            patterns = r"benchmark regression: (\S+)", r"most boots over the limit: (\S+)"
            judged[run] = [set(re.findall(p, text)) if ran else None for p in patterns]
        return judged[run]

    def failing(run):
        return judge(run)[0]

    def slow(run):
        return judge(run)[1]

    def commits(first, last):
        span = json.loads(gh(f"repos/{repo}/compare/{first}...{last}"))
        return span["total_commits"], [
            f"{c['sha'][:7]} {c['commit']['message'].splitlines()[0]}" for c in span["commits"]
        ]

    if names := re.findall(r"regression: ([^\s;]+)", metrics):
        print(report(runs, names, results, failing, commits))
    if names := re.findall(r"most boots over the limit: ([^\s;]+)", metrics):
        print(slow_boots(runs, names, results, slow), end="")


if __name__ == "__main__":
    main(*sys.argv[1:])
