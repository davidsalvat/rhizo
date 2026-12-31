import csv
groups = []
for row in csv.DictReader(open("/task/people.csv")):
    keys = {row["email"].strip().lower(), "".join(filter(str.isdigit, row["phone"]))}
    for group in [g for g in groups if g & keys]:
        groups.remove(group)
        keys |= group
    groups.append(keys)
len(groups)
