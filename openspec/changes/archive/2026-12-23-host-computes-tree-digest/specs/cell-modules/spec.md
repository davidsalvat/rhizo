## MODIFIED Requirements

### Requirement: Reproducible module trees
Two builds from the same lockfile and base SHALL give the same installed
tree digest, and `rhizo module build --twice` SHALL refuse to go on when
they differ. The host SHALL compute the digest from the files of the saved
module, never from what the builder printed. A build whose warm-up changed
any of the builder's files SHALL fail, naming them, and write no module.
`rhizo module review` and `approve` SHALL compute the digest again and refuse
a module whose manifest names another.

#### Scenario: Two builds
- **WHEN** a module is built twice from one lockfile
- **THEN** both tree digests are equal and the manifest records it

#### Scenario: A package that changes files when imported
- **WHEN** a module is built from a package whose import changes a file, its size the same, after the builder printed `ready`
- **THEN** the build fails naming that file, and no module is written

#### Scenario: A manifest naming another tree
- **WHEN** a module file whose manifest names another tree digest than its files have is reviewed or approved
- **THEN** it is refused, and nothing is signed
