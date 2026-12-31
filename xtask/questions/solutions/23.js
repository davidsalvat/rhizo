const best = new Array(2501).fill(0);
for (const l of require("fs").readFileSync("/task/things.csv", "utf8").trim().split("\n").slice(1)) {
  const [, weight, value] = l.split(",").map(Number);
  for (let w = 2500; w >= weight; w--) best[w] = Math.max(best[w], best[w - weight] + value);
}
best[2500]
