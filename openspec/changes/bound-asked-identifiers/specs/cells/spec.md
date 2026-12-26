## MODIFIED Requirements

### Requirement: A cell leaves the host identifiers
Once half of the identifiers were given, the kernel SHALL refuse what a
cell asks for that takes one, a child, a module or a move to a root, with
`EDQUOT`, and SHALL go on making and moving cells for the host.

#### Scenario: Past the half
- **WHEN** 2^31 identifiers were given, and a cell with the right to spawn asks for a child
- **THEN** it is refused with `EDQUOT`, and the host still spawns, forks, resumes and moves cells

## ADDED Requirements

### Requirement: A domain leaves identifiers to the others
What the cells of a domain ask for that takes an identifier SHALL be
counted, and refused with `EDQUOT` once the count is a sixteenth of what is
left of the first half of the identifiers at that moment. A domain that comes
out of another, by promotion, as a parent ends or by a move of the host,
SHALL go on with the same count, and so SHALL a cell resumed in its domain. A
root the host makes or loads from a file SHALL start one of its own.

#### Scenario: One domain asks for all it can
- **WHEN** a cell makes and ends children until it is refused
- **THEN** a cell of another root still gets a child, and the host still copies cells of the refused domain

#### Scenario: Promoting children gives no more
- **WHEN** a cell promoted a child with the right to spawn, was then refused, and the promoted cell asks for a child
- **THEN** the promoted cell is refused too

#### Scenario: Suspending gives no more
- **WHEN** a refused cell is suspended and resumed, and asks again
- **THEN** it is refused

### Requirement: Identifiers running out are told in time
Each refusal under "A domain leaves identifiers to the others" SHALL leave an
audit record, folded as other denials. When three quarters of the first half
were given, the next request of a cell that takes one SHALL leave one record,
once since the kernel started, that names a living root whose count is the
highest and that count.

#### Scenario: Three quarters used
- **WHEN** three quarters of the first half were given, and two cells ask for children
- **THEN** there is one record of it, and it names the root that asked for most
