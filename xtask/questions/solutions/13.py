import os
with open("/task/long.txt") as f:
    every = f.readlines()
os.makedirs("/task/parts", exist_ok=True)
starts = range(0, len(every), 100)
for n, start in enumerate(starts, 1):
    with open(f"/task/parts/part-{n:02}.txt", "w") as f:
        f.writelines(every[start:start + 100])
len(starts)
