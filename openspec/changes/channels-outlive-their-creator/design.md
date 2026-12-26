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

## D2. Without a parent to take them

| The cell that ended | Why nobody takes its channels |
|---|---|
| A root | Its limit goes back to the kernel |
| A module | Its limit goes back to the module budget, not to what its parent may use itself. A module could take that from its parent by ending |
| A child of a template | A template runs nothing and has no meter |

These channels close to new messages. A send on either end fails with `EPIPE`, as
to a peer that closed; senders that wait for room wake and get it too. What waits
is delivered, then end of file. `poll` says that an end is readable, and writable
so that a send reports the error.

**What stays uncounted** is what waited when the creator ended, until it is read
or its ends close: at most 512 KiB for each such channel, and it can only shrink.
It is memory taken, not memory promised, so what is set aside for others stays
free.

**Rejected:**
- *Ending the channels with their creator:* a message already sent would be lost.
- *Counting them against the cells that hold the ends:* an end is received in a
  message. Taking it would have to be refused for memory, or push its receiver
  past its limit at the will of the sender.
- *Closing to new messages in every case:* simpler, but a child that sets up
  channels for others and ends is an ordinary use.

## D3. Who can be denied room by it

- **The parent**, of what its child counted, as long as cells keep the ends open.
  It never had that part while the child lived. It can end its own descendants
  that hold them; a holder elsewhere has the end by a handle somebody granted.
  Bounds: the child's limit, and 128 ends for each holder.
- **Those who use a channel of a root or module that ended:** their next send
  fails.
- **Nobody else.** No sibling and no other domain counts anything new.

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
