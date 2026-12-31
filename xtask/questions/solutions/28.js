require("fs").readFileSync("/task/data-2.csv", "utf8").trim().split("\n").slice(1).reduce((sum, l) => sum + Number(l.split(",")[1]), 0)
