const rows = require("fs").readFileSync("/task/people.csv", "utf8").trim().split("\n").slice(1).map((l) => l.split(","));
const above = rows.map((_, i) => i);
const top = (i) => (above[i] === i ? i : top(above[i]));
const first = new Map();
rows.forEach(([, mail, phone], i) => {
  for (const key of [mail.trim().toLowerCase(), phone.replace(/\D/g, "")]) {
    if (first.has(key)) above[top(i)] = top(first.get(key));
    else first.set(key, i);
  }
});
above.filter((a, i) => a === i).length
