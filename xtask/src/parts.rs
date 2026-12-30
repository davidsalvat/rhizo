//! `--part K/N`: one share of the test steps, so several machines run a
//! full `test` or `ci` between them (change `faster-ci-2`).
//!
//! The steps are dealt by their estimated cost, most expensive first, each
//! to the part with the least so far. The deal depends only on the list of
//! steps and `N`, never on what a run selects, so the parts of one `N` hold
//! every step exactly once; a step missing from [`COSTS`] costs 1 and is
//! still dealt.

/// Estimated host CPU-seconds of each step (its time multiplied by the host
/// CPUs it is given) on GitHub's 4-CPU x86_64 runner, from CI run
/// 52109654614 (design `spread-ci`).
const COSTS: &[(&str, u32)] = &[
    ("host", 774),
    ("control", 386),
    ("ktest-smp", 384),
    ("ktest", 235),
    ("ktest-packages", 10),
    ("ktest-bun", 10),
    ("differential", 5),
    ("ktest-hang", 5),
    ("ktest-node", 4),
];

/// Runs in the last part whatever the deal says: the first one also lints, so
/// it ends last.
const IN_LAST: &str = "ktest-icount";

fn cost(step: &str) -> u32 {
    COSTS
        .iter()
        .find(|(s, _)| *s == step)
        .map_or(1, |&(_, c)| c)
}

/// Parses `K/N` (1 <= K <= N).
pub fn parse(value: &str) -> Result<(usize, usize), String> {
    let bad = || format!("--part needs K/N with 1 <= K <= N, not `{value}`");
    let (k, n) = value.split_once('/').ok_or_else(bad)?;
    let (k, n) = (
        k.parse::<usize>().map_err(|_| bad())?,
        n.parse::<usize>().map_err(|_| bad())?,
    );
    if k == 0 || k > n {
        return Err(bad());
    }
    Ok((k, n))
}

/// The part (1 to `n`) that runs `step`, among `steps`.
pub fn part_of(step: &str, steps: &[&str], n: usize) -> usize {
    if step == IN_LAST {
        return n.max(1);
    }
    let mut order: Vec<&str> = steps.to_vec();
    // Most expensive first; ties keep the list's order.
    order.sort_by_key(|s| std::cmp::Reverse(cost(s)));
    let mut load = vec![0u32; n.max(1)];
    for s in order {
        let part = (0..load.len()).min_by_key(|&p| load[p]).unwrap_or(0);
        if s == step {
            return part + 1;
        }
        load[part] += cost(s);
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[&str] = &[
        "host",
        "differential",
        "boot",
        "ktest",
        "ktest-smp",
        "ktest-node",
        "ktest-packages",
        "control",
        "ktest-should-panic",
        "ktest-hang",
        "ktest-new-step",
    ];

    #[test]
    fn every_step_runs_in_exactly_one_part() {
        for n in 1..=5 {
            for step in STEPS {
                let part = part_of(step, STEPS, n);
                assert!((1..=n).contains(&part), "{step} in part {part} of {n}");
            }
        }
    }

    #[test]
    fn the_first_part_leaves_the_counted_clock_to_the_last() {
        for n in 1..=5 {
            assert_eq!(part_of(IN_LAST, STEPS, n), n);
        }
    }

    #[test]
    fn two_parts_share_the_cost() {
        // CI's parts leave out the first, the host tests.
        for steps in [STEPS, &STEPS[1..]] {
            let load = |k| -> u32 {
                let part = steps.iter().filter(|s| part_of(s, steps, 2) == k);
                part.map(|s| cost(s)).sum()
            };
            let (a, b) = (load(1), load(2));
            assert!(a.min(b) * 5 >= (a + b) * 2, "{a} against {b}");
            // The two longest steps go to different machines.
            let mut longest = steps.to_vec();
            longest.sort_by_key(|s| std::cmp::Reverse(cost(s)));
            let part = |s| part_of(s, steps, 2);
            assert_ne!(part(longest[0]), part(longest[1]));
        }
    }

    #[test]
    fn part_values_are_checked() {
        assert_eq!(parse("1/2"), Ok((1, 2)));
        assert_eq!(parse("3/3"), Ok((3, 3)));
        for bad in ["0/2", "3/2", "1", "a/2", "1/", "/2"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
