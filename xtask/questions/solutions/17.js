const staff = JSON.parse(require("fs").readFileSync("/task/staff.json", "utf8"));
const people = staff.groups.flatMap((g) => g.teams).flatMap((t) => t.people);
const ages = people.map((p) => p.age).filter((a) => a != null).sort((a, b) => a - b);
(ages[Math.floor((ages.length - 1) / 2)] + ages[Math.floor(ages.length / 2)]) / 2
