# Design

## D1. The operator's rights, bounded by the file's

The right granted is the intersection of three: what the operator wrote, what
the file records under the label, and the rights a cell handle can have.

The file's rights stay as an upper bound because the program saved there never
had more, so more would be a new grant: `rhizo grant` is for that. They are no
longer a grant by themselves.

The exposure check of any grant of the host still applies, and the binding is
still made when the cell resumes, as today.

*Rejected.* Granting what the operator wrote whatever the file records: it
needs no intersection, but `--bind` would become a second `rhizo grant`.
Asking the operator to confirm the file's rights on the terminal: scripts load
files too, and people confirm.

## D2. Without rights: `observe`

`--bind tools=3` asks for `observe`, the only right that changes nothing in
the target. It does read the target's output, so it is not harmless, but the
operator named that cell.

`rhizo load` prints one line for each binding, whether or not rights were
given:

```text
tools on cell 3: observe (the file asked for observe,message,control)
```

`rhizo` reads the asked rights from the file it is about to send, with the
same checks as the kernel. The audit record says both too, from the kernel's
own reading.

The file is untrusted, and so is what is printed of it. Rights are printed from
`rhizo`'s fixed list of names, one for each bit it knows, and unknown bits as
their number, never as bytes of the file. The label goes through the filter
that cells' text goes through before a terminal.

The file is read twice, by `rhizo` for the line and by the kernel for the
grant. A test holds the two together: the rights in the line are those that
`rhizo grants` lists once the cell has resumed.

If the intersection is empty, the kernel refuses the load, as it does a label
the file does not record, so nothing is left to fail at the resume:

```text
binding `server` to cell 4: the file asks for message, and observe was given
```

This is the usual case for a handle that only opens a channel, and the message
tells the operator what to add.

## D3. Older kernels and older tools

- A binding is a label and a cell in protocol 13, and gains 16 bits of rights
  in protocol 14.
- A new `rhizo` refuses `--bind` on a kernel of protocol 13, which would grant
  what the file says. `load` without `--bind` works as today.
- A new kernel reads a binding of protocol 13 as one without rights:
  `observe`. An older `rhizo` that bound a `message` handle is therefore
  refused, with the reason, instead of keeping the hole open.

## D4. What changes in the repository

Found by searching for `--bind`, `bind:` and `.bind(` outside the archive:

| Where | Today | Becomes |
|---|---|---|
| `xtask/src/control.rs`, a cell loaded holding `server` | `--bind server=S` | `--bind server=S:message`, and once without rights, refused |
| the same, whose target has ended | `--bind server=GONE` | `--bind server=GONE:message` |
| the same, a label not recorded and a cell that is not there | `--bind nothing=S`, `--bind server=99999` | the same with `:message`, still refused for their own reason |
| `xtask/src/control.rs`, a diff loaded with its base | `--bind go=I` | unchanged: it recorded `observe` |
| `kernel/src/tests/handles.rs` | `host.bind(cell, handles, label, target)` | a fifth argument, the rights: `MESSAGE` |
| `cli/src/args.rs`, tests and `rhizo help` | `server=4` | also `server=4:message`; refused: an unknown right, an empty list, a right of another kind |
| `crates/rhizo-control/src/tests.rs` | `(label, cell)` | `(label, cell, rights)`, and protocol 13's form read as `observe` |
| `docs/cell-hierarchy.md` | `rhizo load file --bind tools=12` | `rhizo load file --bind tools=12:message`, with the default |

No script, workflow or skill of the repository uses `--bind`.

## Cost

Only a load with bindings pays: two bytes for each, and one `and`.
