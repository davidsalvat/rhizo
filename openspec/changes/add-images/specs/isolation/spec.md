# isolation

## MODIFIED Requirements

### Requirement: Bounded kernel memory per cell
The kernel memory a cell's actions take SHALL be bounded or counted like
its pages: at most 16384 files, directories and links per cell, each created only
when memory for it can be had (`-ENOSPC` otherwise); a `getdents64` answer
of at most 64 KiB; at most 1 MiB of captured output; and one console
report per unknown call number below 1023, and a single one for all larger
numbers.

#### Scenario: Endless names
- **WHEN** cells make directories with the longest names until refused, while another cell takes all memory it can
- **THEN** each is refused with `-ENOSPC`, all end, the kernel keeps running, and every frame comes back

#### Scenario: Connections still closing
- **WHEN** a cell closes as many connections through the network card as it may have sockets, and the peers do not close theirs
- **THEN** its next socket opens and one of those connections ends in its place, first one whose peer has all the cell sent, so that its open sockets and its connections still closing are never more than its quota; and once cells ended, what they wrote last is still sent, on at most 256 such connections in the whole kernel: past that the domain with the most of them loses one

#### Scenario: Closing connections and other cells' limits
- **WHEN** memory limits set aside all that cells may take, and one of the cells closed many connections through the network card whose peers did not, before or after the limits were set, or ended with them
- **THEN** each other cell still takes all of its limit and the kernel keeps running: those connections give way once memory set aside for a cell is needed, down to 16 in the whole kernel, the domain with the most of them losing one each time

#### Scenario: Closing connections and a child's sockets
- **WHEN** a cell with connections closing gives a child some of its sockets
- **THEN** its connections closing give way, so that the two never hold more than the cell was given

#### Scenario: Card buffers with no memory left
- **WHEN** a cell without a memory limit makes sockets, takes all the memory it can, and then connects them through the network card or sends a first datagram on each
- **THEN** each is refused with `-ENOMEM` and the kernel keeps running

#### Scenario: The files of an image
- **WHEN** a cell is made from an image of 7,300 files, directories and links
- **THEN** it has them all and can make more, up to 16,384, and the next one fails with `ENOSPC`
