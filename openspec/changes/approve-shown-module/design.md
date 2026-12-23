# Design

## D1. Refuse, do not remember

The digest the kernel holds of each module file (BLAKE2b-512) is kept with
the waiting add, and compared, with the version, when the add is answered.

Making the child from the module shown even though a newer one is loaded
would give the cell a version its policy's owner has just replaced, and
that module may be unloaded by then. Refusing is one comparison, and the
cell's next `add` asks for the new module.

`ESTALE` is an error no other refusal of `add` gives, so a cell can tell
that asking again may succeed.

## D2. The approver is not shown the digest

It would change the approval message and with it the control protocol. The
kernel compares it instead, so an answer cannot apply to another file.
