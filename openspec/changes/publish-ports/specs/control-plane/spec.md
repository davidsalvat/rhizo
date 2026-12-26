# control-plane

## ADDED Requirements

### Requirement: Published ports in the audit log
The server SHALL add to the audit log a record when a port is published,
with its address, both ports and the cell, and one when it ends.

#### Scenario: Run and kill
- **WHEN** a cell is started with `--publish 8080:80` and killed
- **THEN** `rhizo audit tail` shows both, and `rhizo audit verify` passes

### Requirement: What the help says of publishing
The help of `--publish` SHALL say that any program and web page of this
machine can connect, and that what the cell answers leaves it whatever its
egress policy.

#### Scenario: Help
- **WHEN** `rhizo run --help` runs
- **THEN** its text on `--publish` names web pages, the egress policy, the default address and the form for a browser on Windows

## MODIFIED Requirements

### Requirement: The save right of a scope
Unless its scope was started with `--save`, the kernel SHALL refuse a scoped
client every request that sends a cell's memory or files to the host, and
audit the refusal. `rhizo scope` without `--save` SHALL refuse to start on a
kernel that cannot check this. The client SHALL still get what the cells of
its subtree print.

#### Scenario: A scope without the save right
- **WHEN** a client of a scope started without `--save` suspends a cell of its subtree and asks to save it, in each way, then freezes another into a template and asks to save that
- **THEN** each save is refused and audited as a scope denial, no byte leaves the kernel, and the client still resumes the cell and reads its output

#### Scenario: A scope on an older kernel
- **WHEN** `rhizo scope 3 --socket PATH`, with `--save` or not, meets a kernel of a protocol version before the save right
- **THEN** it does not start, and names the kernel's protocol version and how to upgrade
