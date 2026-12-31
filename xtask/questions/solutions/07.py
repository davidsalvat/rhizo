said, place = "", 0
for c in "Seventy grey herons waited, quite Extraordinarily still, by the frozen Millpond.":
    place = place + 1 if c.isalpha() else 0
    first = ord("A") if c.isupper() else ord("a")
    said += chr(first + (ord(c) - first + place) % 26) if place else c
print(said)
