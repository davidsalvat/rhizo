# Scheduling delta

## ADDED Requirements

### Requirement: A turn does not look at every domain
While cells share the CPUs by weight, choosing the domain to run on a CPU with
many domains SHALL take a number of steps that grows with the logarithm of how
many have work there. The domain SHALL be one that looking at each of them
could choose: of those whose turn it may be, none would finish a slice before.

#### Scenario: The same choice
- **WHEN** cells of random domains and weights run, sleep, wake, leave and change domain on one to four CPUs that keep their domains in trees
- **THEN** at every turn, looking at every domain finds none that would finish before the one that runs

#### Scenario: Times that coincide
- **WHEN** 100, 1,000 or 10,000 domains of one weight have work on one CPU, all with the same virtual time, and each runs whole slices
- **THEN** no turn looks at more than eight of them for each doubling of their number
