import csv, graphlib
jobs = {j["job"]: j for j in csv.DictReader(open("/task/jobs.csv"))}
ends = {}
for job in graphlib.TopologicalSorter({n: j["after"].split() for n, j in jobs.items()}).static_order():
    before = [ends[a] for a in jobs[job]["after"].split()]
    ends[job] = int(jobs[job]["hours"]) + max(before, default=0)
max(ends.values())
