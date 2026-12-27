# Tasks

- [ ] 1.1 Copies of a live cell take its calls' deadlines. Verify with an in-kernel test, seen failing before: a copy made 1.5 s into a wait of 2 s times out when its source does; `cell.fork_insns` and what else CI counts within its bounds
