# Design

## D1. The room follows the limit

When a child ends, what it reserved goes back to its parent. The channels it made
and that still live go the same way: each counts its room against the parent, and
the parent gets it back when the channel ends.

**An ancestor at its limit** is not pushed past it by this. The child counted that
room within its own limit, which the parent gets back in the same step. The parent
has less to use than if the channels had ended, but never less than while the child
lived. If it needs more, it is refused as any cell at its limit, until the channels
end.

One case is different: the child's limit was lowered below what it held. Then the
parent may end up past its own limit. It keeps all it has and is refused more
until it is below again, as any cell whose limit is lowered (spec `isolation`).

**A parent without a memory limit** counts nothing. Its channels ask for memory
before their queues grow (change `ask-before-queues-grow`), and those it takes
over do so from then on, among its own.

**The parent ended too**, and its end is not applied yet: the channels go on with
its end to the next one up, as the memory set aside for the child does.

**A module** gives its limit back to its parent's module budget, not to what the
parent may use itself, and its room goes there too:

- The parent's node keeps, in bytes, the room of its ended modules' channels that
  still live. What is left of the budget is less by it, so an `add` that does not
  fit beside them is refused, as beside living modules. The parent's own memory is
  untouched.
- The channel table keeps which channels those are, under the parent's number and
  a mark. The host takes the figure from there when a module ends, before it checks
  an `add` or a module's limits, and when it sets a cell's limits. A channel that
  ends in between needs no message: until the next look the budget is only too
  small.
- The meter splits what it sets aside for the budget in two: what is left, and the
  room of those channels, kept for queues as the cell's own is. The sum is the
  same, so a split that is out of date sets nothing aside twice or not at all.
- A cell with a module budget always has a memory limit, so this meter exists,
  suspended or not.
- If the parent ends too, this room goes where its limit goes, with the channels it
  made: to what its own parent may use, or to that parent's module budget if it was
  a module itself.

## D2. Without a parent to take them

| The cell that ended | Who counts its channels |
|---|---|
| A child, also one made **from** a template | Its parent (D1) |
| A module | Its parent's module budget (D1) |
| A root | Nobody: its limit goes back to the kernel |
| A child **of** a template (its parent was frozen) | Nobody: a template runs nothing and has no meter |

The channels nobody counts close to new messages. A send on either end fails with
`EPIPE`, as to a peer that closed; senders that wait for room wake and get it too.
What waits is delivered, then end of file. `poll` says that an end is readable, and
writable so that a send reports the error.

**What stays uncounted** is what waited when the creator ended, until it is read or
its ends close. It can only shrink, and it is memory taken, not memory promised: what
is set aside for others stays free.

- **For each root that ended: at most its own memory limit**, because it counted
  those channels within it (512 KiB of messages each). A root without a limit: what
  its queues could take while it lived (change `ask-before-queues-grow`).
- **For each cell that holds ends: at most 32 MiB** of messages, 128 ends with one
  full queue each to read.
- **A cell cannot repeat it at no cost.** The host makes roots, but a cell can also
  promote a child to root, and end it if it has control of it. The child's reservation
  then leaves the limits of the cell for good. So all that a cell leaves uncounted this
  way fits in memory it gave up, once: with a limit of 64 MiB, never more than 64 MiB.
- **A template's child** runs only if the host froze its parent. A template makes no
  children, so each such child does this once, within its own limit. Cells made from a
  template one after another are not this case: each has a real parent.

**Rejected:**
- *Ending the channels with their creator:* a message already sent would be lost.
- *Counting them against the cells that hold the ends:* an end is received in a
  message. Taking it would have to be refused for memory, or push its receiver
  past its limit at the will of the sender.
- *Closing to new messages in every case:* simpler, but a child that sets up
  channels for others and ends is an ordinary use.

## D3. Who can be denied room by it

- **The parent**, of what its child counted, as long as cells keep the ends open.
  It never had that part while the child lived. Bounds: the child's limit, and
  128 ends for each holder. For a module, it is denied that part of its module
  budget.
- **Those who use a channel of a root that ended:** their next send fails.
- **Nobody else.** No sibling and no other domain counts anything new.

**Who can end a channel handed on.** The maker could revoke what it had derived
from an end it held. Its parent does not get that: the `revoke` request of the
kernel endpoint names a handle the asker holds, and the parent may hold none. The
grants stay as they were, in the name of a cell that is gone. So the ways out are:

- **Before:** a child whose kernel endpoint lacks the `channel` right, and which
  holds no cell handle with the message right, makes no channels.
- **After:** the parent ends its descendants that hold the ends. An end held outside
  its subtree only the host can take: `rhizo grants` shows it, `rhizo revoke` closes
  it, and the parent has the room back.

A request with which a cell ends the channels it counts would need a new version of
the protocol. It is left for a change of its own, if the host's way is not enough.

## D4. Suspended cells

- **A suspended creator** has not ended. Its record goes on counting its channels,
  also those that ended meanwhile, whose room it takes back once it is resumed, as
  today. If it ends while suspended, that is an end like any other.
- **A suspended parent** takes them into its record: into the frames and queues
  counted there, and the meter that keeps its limit set aside. Its resume finds
  them under its new number.

## D5. One step, and the locks

The host applies the end (`settle`), in this order:

1. Until then the channels keep the ended cell's number. Its whole limit is still
   set aside, so queues that grow meanwhile take from that.
2. Under the sockets' lock, the channels pass to the parent's number, or close to
   new messages. If the parent has no memory limit, they ask from here on.
3. The parent's limit grows and it counts the room, in the one change of the
   reserve that also releases what was set aside for the child. The parent does
   not run meanwhile, as for any change of its limit.

A channel that ends between 2 and 3 waits as ended for the parent, which takes the
room back at its next call, after 3. In two changes instead of one, the frames of
full queues would be set aside a second time for a moment.

Channels of the ended cell that ended before 2 are forgotten: nobody counts them.
Nothing here allocates: the list of ended channels has room for the creator of each
live one.

## D6. Cost

A cell that ends pays one look at the channel table, and none while no cell ever
had a handle. A send already checks that the peer is open; that the channel takes
messages is part of the same check. `channel_rtt` must not rise.
