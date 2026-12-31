first, second = (set(open(f"/task/{n}.txt").read().split()) for n in ("first", "second"))
print(*(first - second))
