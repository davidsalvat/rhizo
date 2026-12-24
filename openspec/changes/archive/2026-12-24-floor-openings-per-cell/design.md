# Design

## D1. The mark is on the rule

`rhizo_cap::Rule` gains `opens: bool`. The kernel takes it only for a /32
address, one port and TCP, and answers `Invalid` to any other. A list of
openings beside the policies would need its own rules for copies, resumes and
ends. On the rule there are none to write: whoever holds the policy holds the
opening, and it goes with the cell.

It opens what an exact `--allow` opens, an address denied by name included.

## D2. Order, intersection, ceilings

- **`within` ignores the mark.** It compares destinations. The mark is never
  asked for by a cell, so there is no request to refuse for it.
- **`intersect` keeps the mark only where both rules have it.** So narrowing an
  ancestor to the same rule without the mark takes it from the subtree. A rule
  without the mark must not absorb a narrower one with it when repeats are
  dropped.
- **`full` marks nothing.** Its intersection with a marked rule is the rule
  without the mark. A policy is `full` or a list of rules, so a cell that needs
  everything and the model too has the rule `any:0.0.0.0/0` beside the marked
  one: `rhizo` sends that for `--egress full,model`, where it sends `full` alone
  today. So that its children may still ask for `full`, `within` takes `full` to
  be within a rule for every address, port and protocol.
- **A ceiling has no marks.** It bounds where bytes may go, and is compared with
  `within`. A ceiling made from the egress policy drops them. So `full` as a
  ceiling admits a marked destination, as it does the carved out ones today.

The intersection of two lists stops at 64 rules, which can only lose marks.

## D3. Children

When a cell is placed under a parent, whoever asks, each of its rules is marked
if a marked rule of the parent contains it, and only then. So by construction no
child has a mark its parent lacks. A marked rule is one address and one TCP
port, so "contains" here means the same destination: a child's rule for a range,
several ports or any protocol gets no mark, even if the model is within it. The
same is done when a cell narrows a
descendant, against the rules that descendant had: otherwise narrowing to the
model's rule would cut the model.

A child with `full` gets nothing: `full` is not a rule. A module child is
treated alike: its manifest asks for destinations, and the mark comes from the
parent, never from the module's file.

This gives a child no more than its parent has, which could relay the bytes. An
approval (version 12) shows the mark, as its egress is written the same way.

## D4. Moving and changing a live cell

| Request | Mark afterwards |
|---|---|
| `policy` of a root, by the host | As the request says |
| `policy` of a child, by the host | As D3, from its parent; a mark asked for that the parent lacks is refused |
| `narrow`, by a cell | As D3, from what the descendant had |
| `reparent` under a cell | Where both the cell and the new parent have it |
| `reparent` to a root, or promotion | Kept, as the policy is |

A mark given to a root that has children does not reach them: their rules are
intersected with the root's new ones, and theirs have no mark. The host sets the
policy of each child again, parents first, or the child is made again. Giving it
to them unasked would widen cells the request does not name.

A connection open through a mark that goes is reset, as today for any narrowed
policy: `Net::set_egress` calls `enforce`, which resets what `allows` refuses.

When the cell has ended, its closing connections finish sending, as today. If
the VM's floor is changed in that time they are held to the floor alone, and
those that went through a mark are reset. That loses the last bytes of a
connection whose cell is gone, and opens nothing.

## D5. Files never bring it

The tree section of a snapshot writes a rule as protocol, network and ports. The
mark is not written, so decoding a file gives rules without it, **and the format
does not change**. The protocol byte admits 0 to 2, and others are refused.

- **`load`, `restore`**: egress starts as `none`, or as the host places it. The
  host gives the mark by name, with `--egress model --llm`.
- **Bundles**: the root as above. A member's policy is the intersection of the
  file's with its parent's, marked as any child's is (D3): where the host gave
  the root the mark, a member with the model's rule has it too.
- **Suspend and resume in one VM** do not go through the file: the cell keeps its
  node in the tree, and its policy with it. So do forks and template copies.

## D6. The protocol

A rule's protocol byte gains bit 7, the mark, in `run`, `policy` and the other
requests with a placement, and in the replies that show a policy. In the floor's
rules, in a module's egress, in a ceiling and in any request from a cell the bit
makes the frame malformed.

`rhizo ps --tree` and the `policy` audit record show it as `opens`.

| | Kernel of version 12 | Kernel of version 13 |
|---|---|---|
| Host of version 12 | As today | Refused with `Error::Version`, as every version difference is |
| Host of version 13 | The host cannot send the mark. `--egress model --llm` carves the VM's floor as today, with its `floor` audit record, and says that it opens the endpoint to every cell | The mark |

## D7. Cost

`Net::allows` asks the floor first, as now. Only when the floor refuses does it
look for a marked rule, so a public destination does no new work.
`net.egress_check_insns` measures that path and must not rise. A destination
reached through a mark walks the policy once, at most 64 rules, in place of the
VM's openings.

That marked path is the one an agent takes to its model, at every connection, so
it gets a metric of its own, `net.egress_opened_insns`: a TCP destination the
floor holds, let through by the policy's one marked rule. Its first version, in
its own commit, measures the same destination carved out of the VM's floor, as
now, to compare with.
