const book = require("fs").readFileSync("/task/book.txt", "utf8").split("\n");
book[book.indexOf("Section 2718") + 1]
