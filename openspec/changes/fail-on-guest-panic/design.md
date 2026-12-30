# Design

A step that fails is skipped with its console as the reason. After the results
are printed and written, `cmd` looks in those reasons for the kernel's panic or
exception line, with the readers the tests' failures use
(`report::panic_location`, `report::exception_location`). One place covers every
step, and the steps after the panic still run and give their figures.

It holds for results read with `--from` too, as they keep the reasons. With
`--check` the gate still runs, and its failures follow the panic's.
