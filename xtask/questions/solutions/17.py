import json, statistics
staff = json.load(open("/task/staff.json"))
people = [p for g in staff["groups"] for t in g["teams"] for p in t["people"]]
statistics.median(p["age"] for p in people if p.get("age") is not None)
