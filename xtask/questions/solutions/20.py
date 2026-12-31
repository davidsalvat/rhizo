import collections, csv, json
months = collections.defaultdict(collections.Counter)
for row in csv.DictReader(open("/task/sales.csv")):
    months[row["date"][:7]][row["product"]] += int(row["units"])
found = [
    {"month": m, "units": sum(by.values()), "best": min(by, key=lambda p: (-by[p], p))}
    for m, by in sorted(months.items())
]
with open("/task/summary.json", "w") as f:
    json.dump({"total": sum(m["units"] for m in found), "months": found}, f)
"done"
