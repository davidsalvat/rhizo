# Tasks: pass-on-ready-cells

- [ ] 1.1 Wake an idle CPU for a ready cell before each request (D1). Verify:
  in-kernel test `a_ready_cell_runs_while_requests_are_answered` on 4 CPUs,
  which fails without it on KVM; the time of a refused request and of a child's
  spawn on KVM, with and without it.
