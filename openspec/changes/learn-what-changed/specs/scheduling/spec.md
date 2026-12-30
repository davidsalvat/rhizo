# Scheduling delta

## ADDED Requirements

### Requirement: A change looks at the domains it changes
While cells share the CPUs by weight, the scheduler SHALL learn a change of the
tree of cells from the queued cells of the domains it changed, not from those of
the others. The cells SHALL then run as if every queue had been learnt again.

#### Scenario: One cell of many
- **WHEN** 10,000 cells of 1,000 domains are queued and one changes its share, goes to another domain or ends
- **THEN** the next turn looks at no queued cell of any other domain

#### Scenario: The same as learning all
- **WHEN** cells of random domains run, sleep, wake, leave, come back, change domain and get other shares on one to four CPUs
- **THEN** after each step the accounts, the parts of the weights and the order of every queue are those that learning every queue again gives
