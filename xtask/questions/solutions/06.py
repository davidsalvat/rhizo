plain = lambda l: l.replace(" ", "").lower()
found = [l for l in open("/task/lines.txt").read().splitlines() if plain(l) == plain(l)[::-1]]
print(max(found, key=lambda l: len(plain(l))))
