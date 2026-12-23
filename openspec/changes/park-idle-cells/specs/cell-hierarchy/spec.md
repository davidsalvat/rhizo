## ADDED Requirements

### Requirement: Bounded exposure check
The exposure check SHALL do at most a fixed amount of work, which SHALL
NOT grow with the cells of a domain that hold no handle and have none on
them. A request whose check would pass that bound SHALL be refused,
with `EMLINK` to a cell or the control protocol's `Failed` and the work
needed to the host, SHALL change nothing, and SHALL be audited as a
refused tree request with that reason.

#### Scenario: A large quiet domain
- **WHEN** a domain holds 65,000 cells and one handle, and a cell holding no handle is moved or narrowed
- **THEN** the check does work independent of the 65,000 cells

#### Scenario: A tangle made by a child
- **WHEN** a cell makes 1,000 children with ceiling `none` joined in a ring of channels, under itself with egress `full`, and asks for one more grant among them
- **THEN** the grant is refused with `EMLINK` and nothing changes

#### Scenario: A broker and its workers
- **WHEN** a broker cell and 1,000 workers with ceiling `none`, each with one channel to the broker, sit under a parent with egress `full`
- **THEN** every one of those channels is admitted

#### Scenario: Another domain is not reached
- **WHEN** a cell makes its own component too complex to check
- **THEN** checks in another domain, joined to it by no handle of the host's, do the same work as before

### Requirement: Cutting authority is never too complex
Revoking, killing, ending, closing a handle, and lowering a cell's egress
without changing its ceiling SHALL never be refused for the exposure
check's work. The bound SHALL hold for each hold of the kernel's lock,
however many checks it runs. Promotions at a parent's end SHALL be
checked together after the end, and a promoted child whose check finds
the bound spent SHALL end instead, whichever sibling spent it.

#### Scenario: The parent cuts a tangle
- **WHEN** a child has made its component too complex to check
- **THEN** its parent still lowers the child's egress to `none`, revokes its handles and kills it

#### Scenario: A sibling spends the promotions' budget
- **WHEN** a parent ends with two children to promote, one of them in a component too complex to check
- **THEN** that child ends, and the other may end too if the first spent the budget; neither ends the parent's ancestors' cells
