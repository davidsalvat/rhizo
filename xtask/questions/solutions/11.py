import os, re
total = 0
for at, _, names in os.walk("/task/tree"):
    for name in names:
        if name.endswith(".txt"):
            total += sum(map(int, re.findall(r"\d+", open(os.path.join(at, name)).read())))
total
