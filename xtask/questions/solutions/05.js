const page = require("fs").readFileSync("/task/page.txt", "utf8").toLowerCase();
new Set(page.match(/[a-z]+(?:'[a-z]+)*/g)).size
