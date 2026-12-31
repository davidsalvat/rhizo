const plain = (l) => l.replaceAll(" ", "").toLowerCase();
const mirrored = (l) => plain(l) === [...plain(l)].reverse().join("");
const found = require("fs").readFileSync("/task/lines.txt", "utf8").split("\n").filter(mirrored);
found.sort((a, b) => plain(b).length - plain(a).length);
if (plain(found[0]).length === plain(found[1]).length) throw new Error("two of them");
found[0]
