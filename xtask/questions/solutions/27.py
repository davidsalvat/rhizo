import re
sum(map(int, re.findall(r'"grams": (\d+)', open("/task/parcels.json").read())))
