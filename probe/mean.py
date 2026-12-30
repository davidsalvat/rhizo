# In place of the 99.9th percentiles of the server load: the mean of its 19
# quantiles from 5 % to 95 %, as one quantile moves by whole buckets only.
f = "kernel/src/workloads.rs"
s = open(f).read()
for h in ("sched", "wake"):
    a = f"q(&report.{h}, 999_000)"
    assert s.count(a) == 1
    s = s.replace(a, f"(1..20).map(|i| q(&report.{h}, i * 50_000)).sum::<u64>() / 19")
open(f, "w").write(s)
