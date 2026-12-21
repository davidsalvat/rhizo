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
answers, and sleeps until it is ended. Run with no argument (as `pack_stdlib.py` runs it), it only
imports what it needs.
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


if sys.argv[1:] == ["numpy"]:
    main()
elif sys.argv[1:] == ["random"]:
    draw()
