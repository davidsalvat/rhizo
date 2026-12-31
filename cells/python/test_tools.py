# `python3 cells/python/test_tools.py`: the tools' server as its agent sees it.
import json
import os
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
import tools  # noqa: E402

DIR = tempfile.mkdtemp(prefix="rhizo-tools-")


def call(tool, **args):
    call.id += 1
    reply = json.loads(tools.answer(json.dumps({"id": call.id, "tool": tool, **args}).encode()))
    assert reply["id"] == call.id
    return reply


call.id = 0


def py(code, seconds=5):
    return call("run_python", code=code, seconds=seconds)["output"]


STOPPED = "[stopped after 0.3 seconds; variables and files are kept]"


class Tools(unittest.TestCase):
    def test_the_first_reply_says_that_it_is(self):
        code = (
            "import sys; sys.path.insert(0, sys.argv[1]); sys.dont_write_bytecode = True; import tools\n"
            "for _ in range(2): sys.__stdout__.write(tools.answer(b'{\"tool\": \"run_python\", \"code\": \"1\"}').decode() + '\\n')"
        )
        here = os.path.dirname(os.path.abspath(__file__))
        said = subprocess.run([sys.executable, "-c", code, here], capture_output=True, check=True).stdout
        self.assertEqual([json.loads(r).get("first") for r in said.splitlines()], [True, None])

    def test_a_last_expression_shows_its_value_after_what_was_printed(self):
        self.assertEqual(py("print('a', {'b': 1})\n6 * 7"), "a {'b': 1}\n42\n")
        self.assertEqual(py("import sys; sys.stderr.write('x'); None"), "x")
        self.assertEqual(py("1; 2"), "2\n")
        self.assertEqual(py("x = 1"), "(no output)")
        self.assertEqual(py(""), "(no output)")

    def test_names_stay_and_functions_see_them(self):
        py("import math\nn = 5\ndef f(): return n + 1")
        self.assertEqual(py("n = 6; f()"), "7\n")
        self.assertEqual(py("math.floor(2.5)"), "2\n")

    def test_a_return_of_the_snippet_ends_it_and_shows_its_value(self):
        self.assertEqual(py("n = 5\nif n > 3:\n  return n * 2\nn = 0"), "10\n")
        self.assertEqual(py("n"), "5\n")
        self.assertEqual(py("print('a')\nreturn"), "a\n")
        self.assertEqual(py("return"), "(no output)")
        # Whatever else would run after it, and those of functions are theirs.
        self.assertEqual(py("try:\n  return 1\nfinally:\n  print(2)"), "1\n2\n")
        self.assertEqual(py("def f():\n  return 3\nf()"), "3\n")
        self.assertIn("ZeroDivisionError", py("return 1 / 0"))
        self.assertIn("SyntaxError", py("class A:\n  return 1"))

    def test_the_names_are_those_of_main(self):
        py("import dataclasses, pickle\n@dataclasses.dataclass\nclass P:\n  x: int")
        self.assertEqual(py("pickle.loads(pickle.dumps(P(3)))"), "P(x=3)\n")
        self.assertEqual(py("__name__"), "'__main__'\n")

    def test_errors_are_told_from_the_snippet_on(self):
        told = py("def f():\n  return 1 / 0\nf()")
        self.assertIn('File "<snippet>", line 2, in f', told)
        self.assertTrue(told.endswith("ZeroDivisionError: division by zero\n"), told)
        self.assertNotIn("tools.py", told)
        self.assertIn("SyntaxError", py("let x = 1"))
        self.assertIn("SystemExit: 3", py("raise SystemExit(3)"))
        self.assertIn("EOFError", py("input()"))
        deep = py("def g(n): return g(n + 1) if n % 2 else g(n + 2) + 1\ng(0)")
        self.assertIn("RecursionError", deep)

    def test_output_is_cut(self):
        def left(n):
            return f"\n[{n} characters left out: this is not the whole output]\n"

        a, b = "a" * 2000, "b" * 2000
        self.assertEqual(py("print('a' * 2000 + 'b' * 2000, end='')"), a + b)
        self.assertEqual(
            py("print('a' * 2000 + 'x' + 'b' * 2000, end='')"), a + left(1) + b
        )
        # In many parts, more than is held meanwhile, and the error at the end.
        long = py("print('first')\nfor i in range(10 ** 5): print(i)\n1 / 0")
        self.assertTrue(long.startswith("first\n0\n1\n"), long)
        self.assertIn("\n99999\nTraceback", long)
        self.assertTrue(long.endswith("ZeroDivisionError: division by zero\n"), long)
        # Characters of several bytes are cut between them.
        wide = py("print('\U0001f600' * 4001, end='')")
        self.assertEqual(wide, "\U0001f600" * 2000 + left(1) + "\U0001f600" * 2000)

    def test_a_copy_looks_for_its_channel_often_at_first(self):
        with tempfile.TemporaryDirectory() as rhizo:
            chan, slept = os.path.join(rhizo, "chan"), []

            def write(name, data):
                with open(os.path.join(rhizo, name), "wb") as f:
                    f.write(data)

            def sleep(seconds):
                slept.append(seconds)
                if len(slept) == 200:
                    write("generation", b"a copy's")
                if len(slept) == 210:
                    for n in (3, 4):
                        write(f"chan/tools-{n}", b"")

            os.mkdir(chan)
            write("generation", b"the first")
            with mock.patch.multiple(tools, RHIZO=rhizo), mock.patch("time.sleep", sleep):
                self.assertEqual(tools.channel_after(2), 4)
            self.assertEqual(os.listdir(chan), ["tools-4"])
            self.assertEqual((slept[0], slept[199], slept[209]), (0.001, 0.02, 0.001))

    def test_a_snippet_without_end_is_stopped_and_variables_are_kept(self):
        py("kept = 7")
        for code in [
            "while True: pass",
            "while True:\n  try:\n    while True: pass\n  except Exception: pass",
            "try:\n  while True: pass\nexcept BaseException: pass\nwhile True: pass",
            "import time; time.sleep(30)",
            "import threading; threading.Event().wait()",
            "10 ** 10 ** 9; 1",
            "class R:\n  def __repr__(self):\n    while True: pass\nR()",
        ]:
            with self.subTest(code):
                self.assertTrue(py("print('in')\n" + code, 0.3).endswith(STOPPED))
        # Here `traceback` catches the stop, and says so.
        told = py("class E(Exception):\n  def __str__(self):\n    while True: pass\nraise E()", 2)
        self.assertIn("str() failed", told)
        self.assertEqual(py("kept"), "7\n")

    def test_the_timer_is_set_again_for_each_snippet(self):
        off = "import signal; signal.setitimer(signal.ITIMER_REAL, 0); signal.signal(signal.SIGALRM, signal.SIG_IGN); 1"
        self.assertEqual(py(off), "1\n")
        self.assertEqual(py("while True: pass", 0.3), STOPPED)
        # And ends with it: a signal later would find no snippet.
        self.assertEqual(py("2"), "2\n")
        self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0.0, 0.0))

    def test_what_the_timer_cannot_stop_gets_no_answer(self):
        here = os.path.dirname(os.path.abspath(__file__))
        ask = "import sys; sys.path.insert(0, %r); sys.dont_write_bytecode = True; import tools; tools.run_python(%r, 2)"
        for code in [
            "import signal; signal.setitimer(signal.ITIMER_REAL, 0)\nwhile True: pass",
            "import itertools; sum(itertools.repeat(1))",
        ]:
            with self.subTest(code), self.assertRaises(subprocess.TimeoutExpired):
                subprocess.run([sys.executable, "-c", ask % (here, code)], timeout=6, check=True)

    def test_a_thread_left_behind_does_not_hold_the_next_snippet(self):
        said = py(
            "import threading\ndone, go = [], threading.Event()\n"
            "def later():\n  go.wait(); done.append(1); print('late')\n"
            "thread = threading.Thread(target=later); thread.start(); 'started'"
        )
        self.assertEqual(said, "'started'\n")
        self.assertEqual(py("done"), "[]\n")
        self.assertEqual(py("go.set(); thread.join(); done"), "late\n[1]\n")

    def test_a_snippet_that_replaces_the_output_loses_only_its_own(self):
        py("import sys, io; sys.stdout = io.StringIO(); print('gone')")
        self.assertEqual(py("print('here')"), "here\n")

    def test_random_numbers_are_new_in_a_copy(self):
        with tempfile.TemporaryDirectory() as rhizo:
            old, tools.RHIZO = tools.RHIZO, rhizo
            try:
                state = "import random; state = random.getstate(); random.random()"
                first = py(state)
                again = "random.setstate(state); random.random()"
                self.assertEqual(py(again), first)
                py("random.setstate(state)")
                with open(os.path.join(rhizo, "generation"), "wb") as f:
                    f.write(b"another")
                self.assertNotEqual(py("random.random()"), first)
                self.assertEqual(py(again), first)
            finally:
                tools.RHIZO = old

    def test_files_are_written_added_to_read_and_listed(self):
        name = f"{DIR}/new/deep/f.txt"
        self.assertEqual(call("write_file", path=name, content="ñ1")["output"], f"wrote 2 characters to {name}")
        self.assertEqual(
            call("write_file", path=name, content="2\r\n", append=True)["output"], f"added 3 characters to {name}"
        )
        self.assertEqual(call("read_file", path=name)["output"], "ñ12\r\n")
        self.assertEqual(py(f"import pathlib; pathlib.Path({name!r}).read_text()"), "'ñ12\\n'\n")
        self.assertEqual(call("list_dir", path=f"{DIR}/new")["output"], "deep/")
        self.assertEqual(call("list_dir", path=f"{DIR}/new/deep")["output"], "f.txt")
        self.assertIn("No such file", call("read_file", path=f"{DIR}/none")["error"])
        call("write_file", path=name, content="ñ" * 9000)
        self.assertEqual(call("read_file", path=name)["output"], "ñ" * 8000 + "\n[truncated]")
        call("write_file", path=name, content="añ" * 9000)
        self.assertEqual(call("read_file", path=name)["output"], "añ" * 5333 + "a\n[truncated]")

    def test_every_message_gets_a_reply_that_fits_one(self):
        for bad in [b"", b"[", b"null", b"3", b"{}", b"\xff", b'{"id": 1, "tool": "answer"}', b'{"id": 1, "tool": "write_file"}']:
            self.assertIsInstance(json.loads(tools.answer(bad))["error"], str)
        self.assertEqual(py("chr(0xd800) + 'a'"), "'\\ud800a'\n")
        self.assertEqual(py("print(chr(0xd800))"), "?\n")
        call("write_file", path=f"{DIR}/zeros", content="\0" * 16000)
        reply = tools.answer(json.dumps({"id": 1, "tool": "read_file", "path": f"{DIR}/zeros"}).encode())
        self.assertLessEqual(len(reply), 64 << 10)
        self.assertIn("does not fit", json.loads(reply)["error"])


if __name__ == "__main__":
    unittest.main()
