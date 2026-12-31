## MODIFIED Requirements

### Requirement: Shares by weight hold as charged
While cells share the CPUs by weight, each busy domain's CPU time as the
scheduler charges it SHALL stay within one slice of its weight's part of
the total, plus what the last slice of each domain ran past two timer
ticks, such as one a busy host stretched by stopping the virtual CPU. The
time a slice lasted SHALL be charged in full to the cell that held the CPU.
Tests of shares SHALL measure the charged time over enough slices that one
slice is within their bound.

#### Scenario: Stretched slices
- **WHEN** two busy domains of any weights run slices of any length, up to 20 nominal slices each, with one CPU stepping through the queues of one to four CPUs
- **THEN** after every slice each domain's charged time is within the longest slice so far, two ticks at most, of its weight's part of the total, plus what the last slice of each domain ran past two ticks

#### Scenario: Weights 300 and 100 on a busy host
- **WHEN** two spinning roots of weights 300 and 100 run on one CPU for at least 1 s, and until their charged time is at least 20 of the longest slice charged, while the host runs other work
- **THEN** the root of weight 300 has 70 to 80 % of their charged time

### Requirement: Shares by weight hold for any number of domains
While cells share the CPUs by weight, the domain a CPU runs next SHALL be
chosen so that the bound of "Shares by weight hold as charged" holds for any
number of domains. A domain's finishing virtual time SHALL count the longest
slice so far, two ticks at most: time past two ticks counts in full and is
not a slice. In-kernel test builds SHALL count each domain's charged time
exactly, and other builds SHALL NOT count it.

#### Scenario: Three or more domains, stretched slices
- **WHEN** three to six busy domains of any weights run slices of any length, up to 20 nominal slices each and mixed with short ones, with one CPU stepping through the queues of one to four CPUs
- **THEN** after every slice each domain's charged time is within the longest slice so far, two ticks at most, of its weight's part of the total, plus what the last slice of each domain ran past two ticks

#### Scenario: Many cells do not buy CPU, on a busy host
- **WHEN** on one CPU a domain of 16 spinning cells and a domain of one spinning cell, with equal weights, run for at least 2 s, and until their charged time is at least 20 of the longest slice charged, while the host runs other work
- **THEN** each domain has half of their charged time within 5 %

#### Scenario: Once each domain ran again
- **WHEN** domains that ran past two ticks have each run a slice of two ticks or less since
- **THEN** each domain's charged time is within two ticks of its weight's part of the total

#### Scenario: Waiting after a slice past two ticks
- **WHEN** domains of weights 100, 1000 and 100 are busy on one CPU, and one of weight 100 runs one slice, or five, of 470 ms
- **THEN** the other of weight 100 waits for its next slice at most two rounds, of 12 slices each
