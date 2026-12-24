# Design: skip-idle-save

## D1. Why nothing can change

After the digest, the script of a load imports the module server and then the
packages it was told to. `site-packages` was already on the import path while
the server was imported, last, so a wheel could stand in for a module that the
server looks for and this interpreter lacks. The server is now imported before
`site-packages` is on the path. With no package to import, no code of one runs
before the cell is frozen, so its files are those of the first save.

The condition is that the manifest names no `warm_up`, and nothing else.
