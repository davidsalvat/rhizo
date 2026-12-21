"""An agent that adds numpy as a capability (spec `cell-modules`, "numpy
as a capability"; task 1.4 of `add-cell-modules`).

With the argument `numpy` it prints `ready` and sleeps 50 ms (the host
counts its frames there), adds module `numpy` as `np` through
`rhizo_module`, evaluates a computation in the module's `repl:python`
session over two requests (the second uses a name the first defined), and
prints the answers. Then it prints whether numpy was ever imported into
itself (never: the module runs in a child cell), `done`, and sleeps until
it is ended. With the argument `random` it prints `ready`, adds module
`python` as `py`, prints `draw` and the `random.random()` the module
answers, and sleeps until it is ended.

Benchmarks (`module.` metrics, task 5.1). With `time N` it prints
`ready`, then adds module `python` N times and module `numpy` N times,
each under a label of its own, timing each from its `add` request to
the module's first reply (an empty request) and printing `add MODULE NS`.
It prints `one` after the first `python` and `python` after the last,
sleeping 50 ms after each (the host counts memory there), then `done`,
and sleeps until it is ended; the children stay. With `base` it prints
`warm` and sleeps 50 ms (the host freezes it there, a base template),
then imports numpy, prints `numpy` and sleeps 50 ms (a copy of the base
frozen there is its sub-template). Run with no argument (as
`pack_stdlib.py` runs it), it only imports what it needs.
"""

import sys
import time

sys.dont_write_bytecode = True  # no `__pycache__` next to `rhizo_module.py`
import rhizo_module  # noqa: E402

SETUP = "import numpy as np\nm = np.array([[4.0, 1.0], [1.0, 3.0]])"
ASK = "print('det', round(float(np.linalg.det(m)), 6))\nnp.arange(1, 13).reshape(3, 4).sum(axis=0).tolist()"


def main():
    print("ready", flush=True)
    time.sleep(0.05)
    np = rhizo_module.add("numpy", "np")
    print("added", np.cell, flush=True)
    print(np.eval(SETUP).rstrip("\n"))
    print(np.eval(ASK).rstrip("\n"))
    print("numpy in the agent:", "numpy" in sys.modules)
    print("done", flush=True)
    time.sleep(3600)


def draw():
    print("ready", flush=True)
    time.sleep(0.05)
    py = rhizo_module.add("python", "py")
    print("draw", py.eval("import random\nrandom.random()").strip(), flush=True)
    time.sleep(3600)


def timed(n):
    print("ready", flush=True)
    for module in ("python", "numpy"):
        for i in range(n):
            t0 = time.monotonic_ns()
            m = rhizo_module.add(module, "%s%d" % (module, i))
            m.eval("None")
            print("add", module, time.monotonic_ns() - t0, flush=True)
            if module == "python" and i in (0, n - 1):
                print("one" if i == 0 else "python", flush=True)
                time.sleep(0.05)
    print("done", flush=True)
    time.sleep(3600)


def base():
    print("warm", flush=True)
    time.sleep(0.05)
    import numpy  # noqa: F401 (what the sub-template adds to its base)

    print("numpy", flush=True)
    time.sleep(0.05)


if sys.argv[1:] == ["numpy"]:
    main()
elif sys.argv[1:] == ["random"]:
    draw()
elif sys.argv[1:2] == ["time"]:
    timed(int(sys.argv[2]))
elif sys.argv[1:] == ["base"]:
    base()
