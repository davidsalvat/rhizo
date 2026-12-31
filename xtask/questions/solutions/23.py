import csv
best = {0: 0}  # by weight
for thing in csv.DictReader(open("/task/things.csv")):
    for weight, value in list(best.items()):
        weight += int(thing["weight"])
        if weight <= 2500:
            best[weight] = max(best.get(weight, 0), value + int(thing["value"]))
max(best.values())
