const jobs = {};
for (const l of require("fs").readFileSync("/task/jobs.csv", "utf8").trim().split("\n").slice(1)) {
  const [job, hours, after] = l.split(",");
  jobs[job] = { hours: Number(hours), after: after.split(" ").filter(Boolean) };
}
const end = (job) => (jobs[job].end ??= jobs[job].hours + Math.max(0, ...jobs[job].after.map(end)));
Math.max(...Object.keys(jobs).map(end))
