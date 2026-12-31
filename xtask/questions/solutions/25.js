const program = require("fs").readFileSync("/task/program.txt", "utf8").trim().split("\n").map((l) => l.split(" "));
const r = { a: 0, b: 0, c: 0, d: 0 };
for (let at = 0; at < program.length; at++) {
  const [what, to, x] = program[at];
  const n = r[x] ?? Number(x);
  if (what === "set") r[to] = n;
  if (what === "add") r[to] += n;
  if (what === "mul") r[to] *= n;
  if (what === "mod") r[to] %= n;
  if (what === "jump" && r[to] !== 0) at += n - 1;
}
r.a
