const fs = require("fs");
const months = {};
let total = 0;
for (const l of fs.readFileSync("/task/sales.csv", "utf8").trim().split("\n").slice(1)) {
  const [date, product, units] = l.split(",");
  const by = (months[date.slice(0, 7)] ??= {});
  by[product] = (by[product] ?? 0) + Number(units);
  total += Number(units);
}
const list = Object.keys(months).sort().map((month) => {
  const by = Object.entries(months[month]).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1));
  return { month, units: by.reduce((n, p) => n + p[1], 0), best: by[0][0] };
});
fs.writeFileSync("/task/summary.json", JSON.stringify({ total, months: list }));
"done"
