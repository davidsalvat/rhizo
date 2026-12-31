import csv, collections
sums = collections.Counter()
for row in csv.DictReader(open("/task/orders.csv", newline="")):
    sums[row["region"]] += int(row["amount"])
print(", ".join(str(sums[r]) for r in sorted(sums)))
