"""An agent that installs a package with pip into its own files (spec
`cell-modules`, "Packages installed by an agent stay private"; task 3.3
of `add-cell-modules`).

    pip_agent.py install URL WHEEL [ROOT]

runs pip from its wheel WHEEL in this interpreter (pip runs from a
wheel, as `python pip.whl/pip` does) to install package `rhizo-private`
from the index at URL (`URL/simple`, the host's fake model server). With
ROOT (as `pack_stdlib.py` runs it, so that what pip imports is packed),
it installs under ROOT and stops there; otherwise into the interpreter's
own `site-packages`, prints the package's value, `done`, and sleeps
until it is ended.

    pip_agent.py look

prints whether `rhizo_private` can be imported: `found` or `missing`.
"""

import importlib
import logging
import os
import sys


def install(url, wheel, root):
    # A cell starts with no environment, and pip asks where its cache
    # would be (unused: `--no-cache-dir`) when it is imported.
    os.environ.setdefault("HOME", "/")
    sys.path.insert(0, wheel)
    from pip._internal.cli.main import main as pip

    args = [
        "install",
        "--isolated",
        "--quiet",
        "--no-cache-dir",
        "--no-compile",
        "--disable-pip-version-check",
        "--progress-bar",
        "off",
        "--root-user-action",
        "ignore",
        "--index-url",
        url + "/simple",
        # The host's index speaks plain HTTP, which pip refuses from any
        # host but this machine unless it is named.
        "--trusted-host",
        url.split("//")[1].split(":")[0],
    ]
    if root:
        args += ["--root", root]
    status = pip(args + ["rhizo-private"])
    if status != 0:
        print("pip:", status, flush=True)
        sys.exit(1)
    if root:
        return
    # pip run in-process leaves an audit hook that logs a warning for any
    # import after it (it may have replaced a module already imported):
    # this one is new, and pip has nothing more to say.
    logging.disable(logging.WARNING)
    importlib.invalidate_caches()
    import rhizo_private

    print("installed", rhizo_private.VALUE)
    print("done", flush=True)
    import time

    time.sleep(3600)


def look():
    try:
        import rhizo_private  # noqa: F401
    except ImportError:
        print("missing")
    else:
        print("found")


if sys.argv[1:2] == ["install"]:
    install(sys.argv[2], sys.argv[3], (sys.argv[4:] or [None])[0])
elif sys.argv[1:] == ["look"]:
    look()
