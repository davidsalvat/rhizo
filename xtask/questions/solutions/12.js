const fs = require("fs");
const text = fs.readFileSync("/task/settings.ini", "utf8");
fs.writeFileSync("/task/settings.ini", text.replace(/(\[metrics\][^[]*?\nport = )8080/, (_, before) => `${before}9191`));
"done"
