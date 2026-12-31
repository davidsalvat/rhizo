import collections
found = [l.split() for l in open("/task/access.log")]
[(minute, _)] = collections.Counter(f[0][11:16] for f in found).most_common(1)
print(f"{minute}, {sum(f[0][11:16] == minute and int(f[3]) >= 500 for f in found)}")
