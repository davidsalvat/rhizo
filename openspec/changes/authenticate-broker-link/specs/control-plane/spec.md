# Delta for Control Plane

## ADDED Requirements

### Requirement: The broker's key

`rhizo up` SHALL make a new random key for the accelerator broker of each
VM, keep it in a file only its user can read, and give it to the kernel in
the request that registers the accelerator. The key SHALL NOT appear on a
command line, in an environment, in a log or in an error.

#### Scenario: Starting a VM with an accelerator

- **WHEN** a VM starts with `--accelerator fake`
- **THEN** its cells reach the model, the key's file has mode `0600`, and
  `rhizo down` removes it

#### Scenario: A key file others can read

- **WHEN** `rhizo accel serve` is given a key file its group or others can
  read
- **THEN** it does not start, and says why without the key
