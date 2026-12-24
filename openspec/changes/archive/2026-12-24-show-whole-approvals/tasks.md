# Tasks

- [x] 1.1 The new fields of `Approval` and `Answer` in protocol version 12, once
  version 11 is in main. Verify with host tests: round trips, every truncation
  refused, and version 11 read and written as before.
- [x] 1.2 The kernel fills them in and compares the answer. Verify with
  in-kernel tests: the limits shown are those of the child made; an answer with
  another request's contents makes no child and leaves it waiting; an approval
  sent twice, or followed by the same add, makes one child.
- [x] 1.3 `rhizo approvals`, `approve` and `deny`. Verify with host tests of what
  is printed and of the code, and the `control` test step.
- [x] 1.4 No gated count worse. Verify with the instruction counts of CI.
