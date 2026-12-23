## MODIFIED Requirements

### Requirement: The deny floor from `rhizo up`
`rhizo up` SHALL send the kernel its deny floor (`floor`, protocol version
4) after the hello and before any cell starts: the `--deny CIDR` rules and
the IPv4 addresses of the host's interfaces, and carved out of the floor
the `--model HOST:PORT` endpoint and each `--allow-host-port PORT`, as
exact TCP endpoints, and each `--allow PROTO:CIDR:PORTS`, an endpoint or a
range, at most 64 of each. The kernel SHALL refuse it from a scoped client and
SHALL audit every floor it is given.

#### Scenario: Host service and model endpoint
- **WHEN** the `control` test step runs `rhizo up --model` and a cell with egress `any:0.0.0.0/0:0-65535` connects to another service on the host and to the model endpoint
- **THEN** the first fails with `EACCES`, the second connects, and `rhizo audit tail` shows the refusal as `egress-denied`

#### Scenario: The host's other addresses
- **WHEN** `rhizo up` runs on a host with an interface at 198.51.100.7
- **THEN** the floor it sends denies 198.51.100.7, and the audit record of the floor shows it

#### Scenario: A floor longer than a record
- **WHEN** the rules of a floor do not fit one audit record
- **THEN** the records that follow hold the rest, and every rule is whole in one of them, those carved out first

#### Scenario: More addresses than the floor holds
- **WHEN** the host's interfaces have over 64 addresses that no `--deny` range holds
- **THEN** `rhizo up` fails and says so
