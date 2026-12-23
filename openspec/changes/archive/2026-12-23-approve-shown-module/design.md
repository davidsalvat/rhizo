# Design

## D1. Refuse, do not remember

The host numbers each module as it registers it, from one counter whose
numbers are never reused. A waiting add keeps the number of the module its
approver was shown, compared when the add is answered.

The version and digest would not do. A file-only module has no digest, and
the digest is of the file, while a module's egress and least limits are
given beside it when it is loaded. An approver is shown the egress.

So the same file loaded again while an add waits is refused too. The cell
asks again.

Making the child from the module shown even though a newer one is loaded
would give the cell a version its policy's owner has just replaced, and
that module may be unloaded by then. Refusing is one comparison, and the
cell's next `add` asks for the new module.

`ESTALE` is an error no other refusal of `add` gives, so a cell can tell
that asking again may succeed.

## D2. The approver is not shown the number

It would change the approval message and with it the control protocol. The
kernel compares it instead, so an answer cannot apply to another load.
