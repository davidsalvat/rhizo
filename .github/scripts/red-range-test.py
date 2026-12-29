#!/usr/bin/env python3
"""Tests of red-range.py on made-up runs, without the network or the gate."""
import importlib.util
import pathlib
import unittest

path = pathlib.Path(__file__).with_name("red-range.py")
spec = importlib.util.spec_from_file_location("red_range", path)
red_range = importlib.util.module_from_spec(spec)
spec.loader.exec_module(red_range)

METRIC = "cell.fork_us"


def world(rows):
    """Runs, newest first, from (commit, conclusion, class, value, red)."""
    runs, results, red = [], {}, {}
    for i, (sha, conclusion, klass, value, is_red) in enumerate(rows):
        runs.append({"id": i, "sha": sha, "conclusion": conclusion, "at": f"day {i}"})
        if klass:
            metric = {"name": METRIC, "guest": "rhizo", "vmm": "firecracker", "median": value}
            results[i] = {"runner": {"class": klass}, "metrics": [metric] if value else []}
            red[i] = {METRIC} if is_red else set()
    return runs, results.get, red.get


def commits(first, last):
    return 2, [f"{first}+1 one", f"{last} two"]


def text(rows, metrics=(METRIC,)):
    runs, results, red = world(rows)
    return red_range.report(runs, list(metrics), results, red, commits)


class RedRange(unittest.TestCase):
    def test_range_ends_at_the_first_red_run_of_the_class(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bbb", "failure", "x", 11.0, True),
            ("aaa", "success", "x", 10.0, False),
            ("old", "failure", "x", 12.0, True),
        ])
        self.assertIn("within its limit last on `aaa`", out)
        self.assertIn("2 finished runs in a row over it, the first on `bbb`", out)
        self.assertIn("- aaa+1 one\n- bbb two", out)

    def test_a_green_run_of_another_class_is_no_reference(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bbb", "success", "y", 5.0, False),
            ("aaa", "success", "x", 10.0, False),
        ])
        self.assertIn("within its limit last on `aaa`", out)

    def test_other_classes_show_their_values_oldest_first(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bb2", "success", "y", 6.0, False),
            ("bb1", "success", "y", 5.0, False),
            ("bb0", "success", "z", 5.0, False),
            ("aaa", "success", "x", 10.0, False),
        ])
        self.assertIn("`y`: `bb1` 5, `bb2` 6", out)
        self.assertNotIn("`z`", out)

    def test_its_own_values_show_a_creep_older_than_the_range(self):
        rows = [("ccc", "failure", "x", 12.0, True), ("bbb", "success", "x", 11.9, False)]
        rows += [(f"a{n}", "success", "x", n, False) for n in range(9, 0, -1)]
        self.assertIn("this class read: `a5` 5, `a6` 6, `a7` 7, `a8` 8, `a9` 9, `bbb` 11.9, `ccc` 12\n", text(rows))

    def test_no_finished_run_on_the_class_is_said(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bb2", "success", "y", 5.0, False),
            ("bb1", "success", "y", 5.0, False),
        ])
        self.assertNotIn("`y`", out)
        self.assertIn("no earlier finished run on this class", out)
        self.assertNotIn("two", out)

    def test_never_within_its_limit_is_said(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bbb", "failure", "x", 12.0, True),
        ])
        self.assertIn("over it in all 2 finished runs on this class", out)
        self.assertNotIn("two", out)

    def test_cancelled_and_lost_runs_are_counted(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bb2", "cancelled", None, 0, False),
            ("bb1", "failure", None, 0, False),
            ("aaa", "success", "x", 10.0, False),
        ])
        self.assertIn("1 cancelled", out)
        self.assertIn("1 whose results are missing or expired", out)

    def test_a_run_without_the_metric_says_nothing_of_it(self):
        out = text([
            ("ccc", "failure", "x", 12.0, True),
            ("bbb", "success", "x", 0, False),
            ("aaa", "success", "x", 10.0, False),
        ])
        self.assertIn("within its limit last on `aaa`", out)

    def test_lost_results_of_the_red_run_are_said(self):
        out = text([("ccc", "failure", None, 0, False), ("aaa", "success", "x", 10.0, False)])
        self.assertIn("results of this run are missing", out)

    def test_most_boots_slow_is_told_only_twice_in_a_row(self):
        rows = [("ccc", "failure", "x", 5.0, False), ("yyy", "success", "y", 5.0, False)]
        rows += [("bbb", "success", "x", 5.0, False)]
        runs, results, _ = world(rows)
        out = red_range.slow_boots(runs, [METRIC], results, {2: {METRIC}}.get)
        self.assertIn(f"`{METRIC}`: most boots over the limit on `bbb` and on `ccc`", out)
        self.assertEqual("", red_range.slow_boots(runs, [METRIC], results, {1: {METRIC}, 2: set()}.get))
        self.assertEqual("", red_range.slow_boots(runs[:2], [METRIC], results, {}.get))

    def test_a_figure_with_two_levels_shows_its_lowest_boot(self):
        metric = {"name": METRIC, "guest": "rhizo", "vmm": "firecracker", "median": 9, "boots": [9, 4, 9.5]}
        self.assertAlmostEqual(4, red_range.value({"metrics": [metric]}, METRIC))


if __name__ == "__main__":
    unittest.main()
