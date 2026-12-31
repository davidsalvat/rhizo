program = [l.split() for l in open("/task/program.txt")]
r, at = dict.fromkeys("abcd", 0), 0
while at < len(program):
    what, to, x = program[at]
    x = r[x] if x in r else int(x)
    at += x if what == "jump" and r[to] else 1
    if what != "jump":
        r[to] = {"set": x, "add": r[to] + x, "mul": r[to] * x, "mod": x and r[to] % x}[what]
r["a"]
