const all = require("fs").readFileSync("/task/dates.txt", "utf8").trim().split("\n");
const iso = (text) => {
  const dots = /^(\d+)\.(\d+)\.(\d+)$/.exec(text);
  if (dots) return `${dots[3]}-${dots[2]}-${dots[1]}`;
  if (/^\d{4}-/.test(text)) return text;
  return new Date(`${text} UTC`).toISOString().slice(0, 10);
};
all.map(iso).sort().join(", ")
