# Scheduling delta

## ADDED Requirements

### Requirement: A turn does not look at every domain
While cells share the CPUs by weight, choosing the domain to run on a CPU with
many domains SHALL take a number of steps that grows with the logarithm of how
many have work there. The domain SHALL be the one that looking at each of them
would choose.

#### Scenario: The same choice
- **WHEN** cells of random domains and weights run, sleep, wake, leave and change domain on one to four CPUs, once with trees and once looking at every domain
- **THEN** both run the same cell at every turn

#### Scenario: Times that coincide
- **WHEN** 100, 1,000 or 10,000 domains of one weight have work on one CPU, all with the same virtual time, and each runs whole slices
- **THEN** no turn looks at more than eight of them for each doubling of their number
