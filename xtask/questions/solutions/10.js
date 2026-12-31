const fs = require("fs");
const seen = new Map();
let twins;
for (const name of fs.readdirSync("/task/files").sort()) {
  const text = fs.readFileSync(`/task/files/${name}`, "utf8");
  if (seen.has(text)) twins = `${seen.get(text)}, ${name}`;
  seen.set(text, name);
}
twins
