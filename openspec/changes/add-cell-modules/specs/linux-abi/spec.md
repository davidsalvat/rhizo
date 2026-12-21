## ADDED Requirements

### Requirement: Fixed file modes
Files SHALL keep fixed modes (0644, directories 0755). `umask` SHALL
answer 022, the mask those modes show, whatever mask it is given.
`chmod`, `fchmod` and `fchmodat` SHALL succeed on a file that exists and
change nothing, and fail as `stat` fails otherwise (`ENOENT`, `EBADF`,
`EFAULT`).

#### Scenario: pip sets modes
- **WHEN** pip reads the mask with `umask` and sets the mode of the files it installs
- **THEN** each call succeeds, and the files show 0644
