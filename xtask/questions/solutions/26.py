import csv
from decimal import Decimal
rows = csv.DictReader(open("/task/payments.csv"), delimiter=";")
print(sum(Decimal(r["amount"].replace(",", ".")) for r in rows))
