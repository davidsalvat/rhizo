## ADDED Requirements

### Requirement: The kernel stays within its reserve
The runner SHALL check after every in-kernel test that the kernel stayed within
its reserve: each time the kernel's heap grew, the frames set aside for cells
were free. A test after which it had not SHALL fail with its name and how many
frames past the reserve it was.

#### Scenario: A test that takes the kernel past its reserve
- **WHEN** a test has the heap take the whole reserve and 16 frames set aside for cells, and returns
- **THEN** the run fails, naming the test and the frames past the kernel's reserve
