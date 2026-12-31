import glob, os, collections
same = collections.defaultdict(list)
for path in glob.glob("/task/files/*"):
    same[open(path).read()].append(os.path.basename(path))
[twins] = [names for names in same.values() if len(names) > 1]
print(", ".join(sorted(twins)))
