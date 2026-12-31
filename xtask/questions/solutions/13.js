const fs = require("fs");
const all = fs.readFileSync("/task/long.txt", "utf8").trimEnd().split("\n");
fs.mkdirSync("/task/parts", { recursive: true });
let n = 0;
while (n * 100 < all.length) {
  const part = all.slice(n * 100, n * 100 + 100).join("\n") + "\n";
  fs.writeFileSync(`/task/parts/part-${String(++n).padStart(2, "0")}.txt`, part);
}
n
