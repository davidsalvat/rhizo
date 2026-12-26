# Design: take-transfers-first

## D1. Where the bytes stop

**Decided by the coordinator: in a file of the relay's.** The relay is
already between the two sides, so nothing else has to change, neither the
kernel nor the protocol.

- **`load`:** the transfer's thread copies the announced bytes from the
  client's descriptor to the file. Then it opens the listener, sends the
  request to the kernel, and gives it the file. A descriptor that ends early
  fails the request, and the kernel is not asked. What the kernel refuses,
  such as a parent without room, it so refuses after the client gave its
  bytes to the relay, no longer before.
- **`save`:** the request goes to the kernel at once, and the thread takes
  its bytes to the file as fast as they come. The kernel's reply waits in the
  relay: the thread gives the client the bytes and then the reply, so a
  client that has its reply has the whole file, as before. If the kernel
  failed, the client gets that reply and no bytes.
- **In memory instead?** Four transfers of the VM's size do not fit in a
  process that serves clients.
- **Each request with its thread.** The thread answers its request, whatever
  the end. So other requests of the client go on, and those it sends after a
  `load` may be answered before it. A `load`'s request reaches the kernel
  later than those; a `save`'s keeps its place.

**The file** is made in the state directory, which only its user reaches
(mode 0700), with mode 0600, and its name is removed before a byte is
written. It is gone with the thread, also if the relay is killed.

**Its size.** What `load` announces is known, and more than the VM's memory
could never be loaded: refused before a byte is read. A `save` that brings
more ends, as with `rhizo save` ("Received transfers are bounded"). A host
that cannot store it fails that request with the system's reason.

**What stays free.** The audit log is in the same directory, and the server
writes the records of every cell there. So the relay writes no byte that
would leave less than **256 MiB** free on that file system: the log starts
its next file after 64 MiB, so this is room for four of them, time enough
for the operator to act. The relay asks the system what is free (`fstatvfs`,
what a process without privileges may use) before a transfer starts and
before each MiB it writes. So transfers side by side and other scopes count,
with nothing shared between them; each can go over by the MiB it is at.
A request that finds too little fails with that reason.

A state directory on a `tmpfs` keeps these bytes in the host's memory.

## D2. What stays

- The audit record of a `save` is in the log before the client gets a byte.
  It is looked for as the kernel connects, as before, for up to 1 s: the
  kernel waits for that, not for the client.
- A transfer ends when the client leaves, when the VM goes, and when the
  kernel closes or replies before the relay has moved every byte. While a
  regular file of the client's is read, the thread waits for the system.
- The copy to and from the client has **no limit of time**. A client that
  gives or takes nothing keeps one of the 4 places of its own scope until it
  leaves: it holds up itself and the other clients of that socket, nobody
  else.
- The kernel's own limit ("Minimum transfer rate") stays, for the host's end
  whoever it is.

## D3. Cost

Each byte is written once more and read once more. The figures of a `save`
and a `load` before and after are in the pull request.
