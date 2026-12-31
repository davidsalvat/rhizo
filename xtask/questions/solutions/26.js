const rows = require("fs").readFileSync("/task/payments.csv", "utf8").trim().split("\n").slice(1);
const cents = rows.reduce((sum, l) => sum + Number(l.split(";")[2].replace(/[.,]/, "")), 0);
(cents / 100).toFixed(2)
