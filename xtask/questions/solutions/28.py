import csv
sum(int(r["weight"]) for r in csv.DictReader(open("/task/data-2.csv")))
