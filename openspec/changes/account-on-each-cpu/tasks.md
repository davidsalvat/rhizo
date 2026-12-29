# Tasks

- [x] 1.1 An account of each domain on each CPU, with a property test that each
  cell with work gets time whatever the queues hold
  (`every_cell_runs_whatever_the_queues_hold`), and a check after
  each operation that the parts add up (`lanes_follow_the_queues`)
- [x] 1.2 A part that goes and comes back buys nothing
  (`a_part_that_comes_and_goes_buys_nothing`), and a cap stays one
  for all CPUs (`a_cap_is_one_for_all_cpus`)
- [x] 1.3 In-kernel test on four CPUs: every cell of three domains of one
  weight runs (`every_cell_of_every_domain_runs`)
- [x] 1.4 The gated instruction counts, those of a sleep and wake by weight with
  1, 4 and 8 CPUs, and the times on real machines
- [x] 1.5 A CPU's clock runs at the rate of the weights that count there, also
  after one leaves (`a_clock_goes_by_the_weights_left`), checked after each
  operation too (`lanes_follow_the_queues`)
