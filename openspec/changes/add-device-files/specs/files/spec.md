## ADDED Requirements

### Requirement: Device files
Every cell SHALL have `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`
and `/dev/urandom`, character devices with the numbers of Linux, whatever
files it was given. They SHALL take nothing of its memory quota. A cell
restored from a snapshot made before they existed that has a `/dev` of its
own SHALL keep that instead.

#### Scenario: Output thrown away
- **WHEN** a cell sends a program's output to `/dev/null`
- **THEN** the writes succeed, and the cell holds no more memory than before

#### Scenario: Across a suspend
- **WHEN** a cell with `/dev/null` open is suspended and resumed
- **THEN** its descriptor is still on `/dev/null`

### Requirement: A cell cannot change `/dev`
Creating, removing or renaming a name in `/dev`, or `/dev` itself, SHALL
fail and change nothing, for the cell and for files the host gives it. No
view SHALL be mounted there. A volume SHALL have no device files of the
kernel's.

#### Scenario: A file in place of the null device
- **WHEN** a cell renames a file of its own to `/dev/null`, or removes `/dev/null` and creates it
- **THEN** each call fails, and `/dev/null` still drops what is written to it
