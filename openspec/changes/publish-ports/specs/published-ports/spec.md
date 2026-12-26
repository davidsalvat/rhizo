# published-ports

## ADDED Requirements

### Requirement: Publishing a port
`rhizo run` and `rhizo load` with `--publish [ADDRESS:]HOST:CELL` SHALL make
the server of `rhizo up` listen on TCP port HOST of ADDRESS, 127.0.0.2
without one, and carry each connection, every byte in order both ways, to
port CELL of the cell's loopback network. The command SHALL print the whole
address, and `rhizo ps` SHALL show the ports of each cell.

#### Scenario: A web server
- **WHEN** a cell started with `--publish 8080:80` and egress `none` listens on 127.0.0.1:80, and a client of the host fetches a page of 1 MiB from 127.0.0.2:8080
- **THEN** the client gets the page whole, and the cell saw a client at 127.0.0.1

#### Scenario: Nobody listens
- **WHEN** a client connects to a published port and no program of the cell listens on its port
- **THEN** the client's connection is closed with nothing received, and a later one is served once a program listens

### Requirement: Clients a listener has no room for yet
When as many connections wait on the cell's port as its listener lets, the
server SHALL hold the client and ask again, for at most a second, and then
close it with nothing received. A held client SHALL count among the
connections of its cell and of the VM, and nothing SHALL be read from it.
While nobody listens a client SHALL be closed at once.

#### Scenario: More clients at once than wait
- **WHEN** 20 clients connect at once to a published port whose listener lets 5 wait, and the cell goes on accepting
- **THEN** all 20 are served

#### Scenario: A queue that stays full
- **WHEN** a client connects while the queue is full and the cell accepts nobody
- **THEN** the client's connection is closed with nothing received after about a second, and counted as open until then

#### Scenario: A held client that sent all it had
- **WHEN** a client sends its request, closes its sending side and is held, and the cell then accepts it
- **THEN** the cell gets the whole request and the client the whole answer

#### Scenario: Suspended meanwhile
- **WHEN** the cell is suspended, ends or stops listening while a client is held
- **THEN** the client's connection is closed when the server asks next, and the cell stays suspended

### Requirement: A full queue has its error code
The kernel SHALL refuse a `connect` to a listener whose queue is full with
the error code `full` (15), and one to a port nobody listens on with `failed`
(10). A refusal with a code the reader does not know SHALL be malformed.

#### Scenario: Full or nobody
- **WHEN** the host asks for connections to a listener whose queue is full, and to a port nobody listens on
- **THEN** the refusals have the codes `full` and `failed`, and neither leaves a socket in the cell

### Requirement: The port is taken first
The port SHALL be listened on before the cell is made. If it cannot be, the
command SHALL fail with the reason and no cell SHALL be made. A port whose
client went before the cell was made SHALL close.

#### Scenario: A busy port
- **WHEN** `rhizo run --publish 8080:80` runs while another program listens on 127.0.0.2:8080
- **THEN** it fails, names the port, and `rhizo ps` shows no new cell

### Requirement: Addresses beyond this host
An ADDRESS outside 127.0.0.0/8 SHALL be refused unless the command has
`--publish-beyond-this-host`. On 127.0.0.1 and outside 127.0.0.0/8, a port
that the deny floor leaves open on an address of the host SHALL be refused.

#### Scenario: Every interface
- **WHEN** `rhizo run --publish 0.0.0.0:8080:80` runs without the flag
- **THEN** it fails, names the flag and says that other machines could connect

#### Scenario: In the model's place
- **WHEN** the VM was started with `--allow-host-port 11434` and a cell is started with `--publish 127.0.0.1:11434:80`
- **THEN** it is refused, and with `--publish 11434:80` it is not

### Requirement: A browser outside WSL
Under WSL, `run` and `load` with a port on a loopback address other than
127.0.0.1 SHALL say that a browser on Windows may not reach it, name the form
with 127.0.0.1, and say that the cell's pages then share cookies with the
other services of `localhost`. The help SHALL name that form too.

#### Scenario: Under WSL
- **WHEN** `rhizo run --publish 8080:80` runs where the kernel's release is `6.6.87.2-microsoft-standard-WSL2`
- **THEN** the cell runs, 127.0.0.2:8080 is printed, and the message names `--publish 127.0.0.1:8080:80` and the cookies

#### Scenario: Elsewhere
- **WHEN** the same runs on another Linux
- **THEN** the address is printed without that message

### Requirement: The host alone opens connections
Only the server of `rhizo up` SHALL open or feed a published connection. A
cell SHALL gain nothing by a published port: what it can connect to is what
it could connect to without one. Requests of clients to open, feed or, under
a scope, publish SHALL be refused.

#### Scenario: Another cell
- **WHEN** a cell with egress `full` connects to port 8080 of the card's gateway, of the host's addresses and of its own loopback while another cell is published on 127.0.0.2:8080
- **THEN** no attempt reaches the published cell

#### Scenario: A client writes to another's connection
- **WHEN** a client of the server's socket, scoped or not, sends `bytes` with the number of an open connection
- **THEN** it is refused, and neither end of that connection reads anything

### Requirement: Connections never mix
The number of a published connection SHALL not be given to anything else
while it is open. The kernel SHALL refuse a second connection under a number
in use, and SHALL ignore, without an answer, a frame for a number that is not
open.

#### Scenario: The numbers wrap
- **WHEN** the relay's request numbers wrap while a published connection is open
- **THEN** no request and no other connection takes its number

#### Scenario: A late frame
- **WHEN** the server sends bytes for a connection the cell has just closed
- **THEN** no cell and no other connection reads them

#### Scenario: A repeated number
- **WHEN** the server asks for a connection under the number of an open one, to the same cell or another
- **THEN** the kernel refuses it, and the open one goes on and loses no byte

### Requirement: Bounded connections
A published connection SHALL hold at most 272 KiB of the server and, for its
end in the kernel, one socket's memory, counted in the cell from its opening
to its close. A cell without room for it SHALL refuse it. At most 64 SHALL be
open per cell and 256 per VM, those the cell closed and its client did not
among them; one more SHALL be closed at once. Bytes for which the kernel has
no memory SHALL wait without keeping cells from running.

#### Scenario: A client that reads nothing
- **WHEN** a client requests 64 MiB from a cell and reads nothing, while another client of the same cell requests a page
- **THEN** the server holds at most 272 KiB for the first, the cell waits in its write to it, and the second gets its page

#### Scenario: One connection too many
- **WHEN** 64 connections of a cell are open and a client makes another
- **THEN** that one is closed, the 64 go on, and another cell's port still takes connections

#### Scenario: A server that closes first
- **WHEN** a cell closes 64 connections whose clients keep their side open, and a client makes another
- **THEN** that one is refused, and another cell's port still takes connections

### Requirement: Equal parts by cell
Bytes of published connections SHALL enter the queue to the host only under
the limit for cells' output, in equal parts by cell however many connections
it has, the connections of a cell taking turns. At most 256 KiB of them
SHALL wait in that queue.

#### Scenario: Sixty-four loud connections
- **WHEN** a cell sends without pause on 64 connections whose clients read, a second cell on one, and a third, watched, prints one line
- **THEN** `rhizo ps` is answered, the line arrives, audit records arrive, and the second cell gets at least a third of the bytes the first gets

### Requirement: Cells run while bytes move
Moving cells' output and the bytes of their connections, to the host and from
it together, SHALL take at most a sixth of the boot CPU's time while a cell
is ready there, however short the cells' slices, and at most 2 ms and one
piece each way at a time. A cell whose wait ended SHALL count as ready at
once, also when moving bytes ended it. While none is ready, bytes SHALL move
without that limit, and what moved then SHALL hold nothing back later.

#### Scenario: A cell that sends without end
- **WHEN** a cell sends on a connection without pause to a client that takes everything at once, and another cell computes
- **THEN** after each pass that moved bytes the cells have the boot CPU for five times as long as it took before more move

#### Scenario: Sixty-four uploads
- **WHEN** clients send without pause on 64 connections to a cell that reads it all, and another cell computes
- **THEN** both cells and the uploads go on, and the one that computes has at least half of the CPU it has alone

#### Scenario: An upload before a cell computes
- **WHEN** a client sends for a second while no cell has other work, and then a cell computes
- **THEN** the upload goes on beside it

#### Scenario: A cell that waited for room
- **WHEN** a pass takes bytes of a cell that slept because its connection was full, and other cells have more to send
- **THEN** that cell runs before more bytes move, unless cells had their time already

#### Scenario: A sleep that ends while bytes move
- **WHEN** the only cell sleeps, and its sleep ends while clients send without pause
- **THEN** it runs before more bytes move, unless cells had their time already

#### Scenario: No cell is ready
- **WHEN** bytes moved, and every cell waits for something or has another CPU
- **THEN** more bytes move at once, and a cell that becomes ready has its time from the next look on

### Requirement: Cells pay for moving their bytes
The time moving a live cell's bytes takes SHALL count as CPU time of that
cell, against its share, its CPU cap and its limit, and in what it is shown
to use. A cell that waits for a CPU meanwhile SHALL keep its place among the
cells of its domain until it runs, and its domain's place changes at once.

#### Scenario: A capped cell that sends without end
- **WHEN** a cell with a CPU cap sends without pause to a client that takes everything, and another cell computes
- **THEN** the first sends less than its cap's time alone would let it, and the other has no less CPU time than if moving were free

#### Scenario: A limit reached by moving
- **WHEN** moving a cell's bytes takes what is left of its CPU time limit
- **THEN** the cell ends as one out of CPU time with its next slice

### Requirement: Requests go on while bytes wait
Requests from the host SHALL be answered between slices of the cells while
bytes wait, but for those behind such bytes. The server SHALL let one
connection at a time send to the kernel, so that a request waits behind one
and not behind all.

#### Scenario: A request before the bytes
- **WHEN** cells are to run before more bytes move, and the host sends a request, bytes and another request
- **THEN** the first is answered at once, and the other after the bytes

#### Scenario: A request behind uploads
- **WHEN** 32 connections have bytes to send, the way to the kernel is busy, and a client asks for the list of cells
- **THEN** the request is sent before most of those bytes

### Requirement: Ports across suspend and copies
Suspending a cell SHALL keep its port taken and its open connections, and
resuming it in place SHALL lose no byte of them; new connections SHALL be
refused meanwhile and SHALL NOT resume the cell. A cell that sleeps or is
parked SHALL wake for a connection. A copy of the cell, and a file saved of
it, SHALL have no published port. The port SHALL close when the cell ends.

#### Scenario: Suspended during a download
- **WHEN** a cell is suspended and resumed ten times while a client downloads 16 MiB from it
- **THEN** the client gets every byte in order

#### Scenario: A client of a suspended cell
- **WHEN** a client connects to the port of a suspended cell
- **THEN** the connection is closed, the cell stays suspended, and after a resume the next one is served

#### Scenario: Fork
- **WHEN** a cell with a published port and an open connection is forked
- **THEN** the source serves the connection and the port, and the copy reads `ECONNRESET` on its inherited one

### Requirement: Published connections across a lost link
When the connection between the server and the kernel ends, every published
connection SHALL end with a reset on both sides, never as an orderly close,
and no part of a frame that arrived in part SHALL be delivered. Published
ports SHALL serve again once the server is connected again.

#### Scenario: Lost in the middle of an upload
- **WHEN** the link ends after half of a `bytes` frame of an upload
- **THEN** the cell reads `ECONNRESET` and no byte of that frame, the client's connection is reset, and a new connection is served afterwards

### Requirement: Publishing needs vsock
Where the control channel is the serial line, `--publish` SHALL be refused
before a cell is made, saying why and what to change.

#### Scenario: QEMU without a socket device
- **WHEN** `rhizo run --publish 8080:80` runs on a VM whose control channel is the serial line
- **THEN** it fails, names `/dev/vhost-vsock`, and no cell is made
