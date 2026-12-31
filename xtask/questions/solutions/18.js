const minutes = {};
for (const l of require("fs").readFileSync("/task/access.log", "utf8").trim().split("\n")) {
  const minute = (minutes[l.slice(11, 16)] ??= { all: 0, failed: 0 });
  minute.all++;
  if (Number(l.split(" ")[3]) >= 500) minute.failed++;
}
const [first, second] = Object.entries(minutes).sort((a, b) => b[1].all - a[1].all);
if (first[1].all === second[1].all) throw new Error("two of them");
`${first[0]}, ${first[1].failed}`
