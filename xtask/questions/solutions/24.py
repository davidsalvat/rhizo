from itertools import permutations
names = ["Ana", "Bo", "Cai", "Dov", "Eva", "Fin", "Gus", "Hoa"]
for a, b, c, d, e, f, g, h in permutations(range(1, 9)):
    if a < f and b + 1 == e and c % 2 == 0 and abs(f - g) == 3 and h == 8 and abs(d - h) == 1 and g < e < c:
        print(", ".join(n for _, n in sorted(zip((a, b, c, d, e, f, g, h), names))))
