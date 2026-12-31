const read = (n) => require("fs").readFileSync(`/task/${n}.csv`, "utf8").trim().split("\n").slice(1).map((l) => l.split(","));
const ours = new Set(read("customers").filter((c) => c[1] === "PT").map((c) => c[0]));
const sum = read("orders").filter((o) => ours.has(o[0])).reduce((n, o) => n + Number(o[1]), 0);
Math.floor(sum / ours.size)
