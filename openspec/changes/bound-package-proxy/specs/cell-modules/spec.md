## MODIFIED Requirements

### Requirement: Package proxy
`rhizo proxy` SHALL serve a builder only the projects, versions and files
the build's lockfile names, fetched from the configured index over
verified TLS, each checked against its pinned SHA-256 before any byte is
served; requests without a live build token SHALL get `403`. It SHALL
listen only where the guest reaches the host and log every request, up to
the limits of "Package proxy limits".

#### Scenario: Off-list and tampered files
- **WHEN** a builder asks the proxy for a project outside its lockfile, and upstream serves a pinned file with other bytes
- **THEN** the first gets `404`, the second `502` with no byte served, the build fails, and both are in the proxy's log

## ADDED Requirements

### Requirement: Package proxy limits
A request to the package proxy SHALL end by one deadline, which covers every
redirect, retry and the reply, and which never passes its build's. The end of
a build SHALL stop its requests, and a build that outlived its time SHALL
fail. At most one request SHALL go upstream at a time. A build's requests,
the logged requests that name no live build, and the text a client or the
index puts in a log line SHALL each have a limit; past its own, a build SHALL
be answered `503`.

#### Scenario: Silent index
- **WHEN** four requests of a build wait for an index that never answers
- **THEN** all end by their deadline, after one connection to the index

#### Scenario: Flood of refused requests
- **WHEN** a client without a live token sends requests with long paths without end
- **THEN** the log stops growing, saying that no more are logged, and lines of builds are still written

#### Scenario: Slow file
- **WHEN** the proxy takes longer than a minute to bring a pinned file
- **THEN** the builder waits for it and installs it

### Requirement: Builds end
`rhizo module build` SHALL end a builder that has not finished within the
build's time, or that prints a line longer than 64 KiB, and write no module.

#### Scenario: Silent builder
- **WHEN** a builder prints nothing until the build's time has passed
- **THEN** the build fails saying so, and no builder is left
