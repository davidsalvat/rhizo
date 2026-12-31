const fs = require("fs");
let sum = 0;
for (const entry of fs.readdirSync("/task/tree", { recursive: true, withFileTypes: true })) {
  if (!entry.isFile() || !entry.name.endsWith(".txt")) continue;
  const text = fs.readFileSync(`${entry.parentPath}/${entry.name}`, "utf8");
  for (const [n] of text.matchAll(/\d+/g)) sum += Number(n);
}
sum
