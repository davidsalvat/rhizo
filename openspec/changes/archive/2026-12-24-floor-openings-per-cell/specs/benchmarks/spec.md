## ADDED Requirements

### Requirement: The cost of an opening
`cargo xtask bench` SHALL report `net.egress_opened_insns`: one egress check of
a destination the deny floor holds, which the cell's one rule opens for it.

#### Scenario: Metric present
- **WHEN** `cargo xtask bench --icount-only` runs
- **THEN** the results contain `net.egress_opened_insns` beside `net.egress_check_insns`
