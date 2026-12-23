## ADDED Requirements

### Requirement: Copies read their source's volumes
A copy of a cell (a fork, or a cell made from a template) SHALL keep each
volume of its source at the same path with the right to read only,
through a grant derived from the source's; its writes SHALL fail with
`EROFS`, through descriptors open for writing too. The source SHALL keep
its rights.

#### Scenario: Two copies of a writer
- **WHEN** a cell writing a file of a volume is forked and both go on writing
- **THEN** the source's writes succeed, the copy's fail with `EROFS`, and the copy reads what the source wrote

#### Scenario: Dataset in a template
- **WHEN** a template holding a volume of 1 GiB read-only is copied 100 times
- **THEN** every copy reads the volume, and together they take no more memory for its data than one
