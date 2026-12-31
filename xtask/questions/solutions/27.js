const text = require("fs").readFileSync("/task/parcels.json", "utf8");
JSON.parse(text.replace(/,(\s*[}\]])/g, "$1")).parcels.reduce((sum, p) => sum + p.grams, 0)
