const text = require("fs").readFileSync("/task/orders.csv", "utf8");
const fields = [...text.matchAll(/("(?:[^"]|"")*"|[^,\n]*)([,\n])/g)].map((m) => m[1]);
const sums = {};
for (let i = 4; i + 3 < fields.length; i += 4) {
  sums[fields[i + 2]] = (sums[fields[i + 2]] ?? 0) + Number(fields[i + 3]);
}
Object.keys(sums).sort().map((r) => sums[r]).join(", ")
