const read = (n) => require("fs").readFileSync(`/task/${n}.txt`, "utf8").trim().split("\n");
const second = new Set(read("second"));
read("first").filter((l) => !second.has(l)).join("|")
