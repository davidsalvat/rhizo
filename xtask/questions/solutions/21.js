const maze = require("fs").readFileSync("/task/maze.txt", "utf8").trim().split("\n");
const far = new Map([["0,0", 0]]);
for (const [at, steps] of far) {
  const [x, y] = at.split(",").map(Number);
  for (const [a, b] of [[x + 1, y], [x - 1, y], [x, y + 1], [x, y - 1]]) {
    const there = maze[b]?.[a];
    if (there && there !== "#" && !far.has(`${a},${b}`)) far.set(`${a},${b}`, steps + 1);
  }
}
far.get("29,29")
