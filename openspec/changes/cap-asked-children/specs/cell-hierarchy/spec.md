## ADDED Requirements

### Requirement: A child without a cap has its parent's
A cell entered below another without a CPU cap SHALL have the cap of its
parent, whether a cell asked for it, the operator runs it there or it is a
module. One that names a cap wider than its parent's SHALL be refused.

#### Scenario: A capped cell asks for children
- **WHEN** a cell capped at 0.25 CPU asks for two children that spin, as forks, programs, copies of a template or modules
- **THEN** it gets both, each capped at 0.25 CPU, and together with it they get at most 0.25 CPU plus one time slice per CPU

#### Scenario: Cells run below a capped one
- **WHEN** the operator runs a cell without a cap below one capped at 0.25 CPU, another below that, and one that names 0.251 CPU
- **THEN** the first two are capped at 0.25 CPU, within that all together, and the third is refused

#### Scenario: Copied and loaded
- **WHEN** below a cell capped at 0.25 CPU, one capped at 0.1 is copied, and one saved without a cap is loaded from its file
- **THEN** the copy is capped at 0.1 CPU and the loaded cell at 0.25

#### Scenario: Moved to another parent
- **WHEN** a cell capped at 0.25 CPU is moved below one capped at 0.1, and then below one capped at 0.5
- **THEN** it is capped at 0.1 CPU from the first move on
