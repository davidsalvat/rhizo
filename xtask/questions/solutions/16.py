import csv
ours = {c["customer"]: 0 for c in csv.DictReader(open("/task/customers.csv")) if c["country"] == "PT"}
for order in csv.DictReader(open("/task/orders.csv")):
    if order["customer"] in ours:
        ours[order["customer"]] += int(order["amount"])
sum(ours.values()) // len(ours)
