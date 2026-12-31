from decimal import Decimal, ROUND_HALF_UP
owed = Decimal("18500.00")
while True:
    owed += (owed * Decimal("0.073") / 12).quantize(Decimal("0.01"), ROUND_HALF_UP)
    if owed <= Decimal("612.40"):
        break
    owed -= Decimal("612.40")
print(owed)
