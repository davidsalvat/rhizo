# Tasks

- [x] 1.1 New connections keep off the card ports of the last ones. Verify with host tests, the first seen failing before: 600 connections one after the other each have a port of their own, whichever side closes first; 3,000 all open, none from a port of the 1,024 before it. The laptop workload on a kernel with 200 ports, on QEMU: no turn of 15 s, where some boots had one
