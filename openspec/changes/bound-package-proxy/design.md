# Design

- **D1. One upstream request at a time.** A mutex, waited for until the
  request's deadline. It bounds memory to one page and makes a file asked for
  twice fetched once, with no table of downloads under way. The builder's
  script asks for one thing at a time, so it loses nothing. A client that
  downloads in parallel (`pip` through `rhizo proxy`) does. A `rhizo proxy`
  that serves several builds makes them wait for each other: one build's slow
  file delays the others' until it ends, or until the 30 minutes of its request,
  and theirs count that wait. A file in the cache waits for nobody, but the page
  that names it does, unless the proxy is offline. Lost: a mutex per
  hash plus a limit of pages at once.
- **D2. `503` for a build past its requests, never `403`.** The builder's
  script reads `403` as the end of its build and goes on to run the package's
  code. For the same reason `end` fails for a build past its time: its token
  died by itself, perhaps before the builder was suspended.
- **D3. The refusals of strangers have a count of their own**, so they cannot
  hide a build's lines. The last one logged says that no more are.
- **D4. `serde`'s derive for the page.** Lost: a limit on the number of commas
  and braces before parsing into a tree, which still leaves about 600 bytes
  for each small object. The derived type holds nothing it does not name, and a
  file must have the fields PEP 691 requires, so what is kept is a small
  multiple of what was read.
- **D5. The VM's memory as the most a transfer brings.** The kernel makes the
  bytes whole in its memory before it sends the first: a cell's or a
  template's, with its shared pages copied in (`save`, also with views), a
  tracked save or a diff (`save_tracked`), and a bundle (`save_tree`). So no
  honest save is refused. The time follows the size at the kernel's own pace:
  it gives up on a MiB that takes longer than 10 s (`TRANSFER_STALL_NS`).
- **D6. No time limit in the script.** The host ends a build that takes too
  long. A second number inside the cell would have to follow it.
