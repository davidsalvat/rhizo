# Design

Names: T = 2^31, where the identifiers cells can ask for stop (`ASKED_IDS`).
L = T less those given since boot, to cells and to the host (`NEXT_ID`): what is
left now.

## D1: a domain asks for at most 1/16 of what is left

A request of a cell that takes an identifier (a child, a module, a move to a root)
is refused with `EDQUOT` unless `asked < L / 16`, rounded down, `asked` being what
the count of its domain holds (D2). This takes the place of the check against T: with
T used up L is 0, and every request is refused. A move within a domain takes no
identifier and is not refused any more.

The count goes up by the identifiers the request took, once it took them, whether it
then succeeds or not. One refused before it took any (no right to it, no memory yet)
is not counted: else a cell at its memory limit could use up its family's part by
asking alone, faster than by making children. One refused after (a copy takes its
identifier before its page tables) is, as it used one up. Domains born as a parent ends cannot be refused; each of them is
counted too. What the host makes is not counted, but lowers L as today.

The rule compares with what is left now, so an honest domain can be refused
because others used the rest. That starts when L < 16 x asked:

| An honest domain that asked for | is refused once this much of T is used |
|---|---|
| 10,000 | 99.99 % |
| 1 million | 99.25 % |
| 10 million | 92.5 % |

The worst order is one hostile root after another: each takes 1/17 of what is left
then, and n of them leave T x (16/17)^n. After 23, less than a quarter is left;
after 46, 6 %; after 81, 0.7 %, and the one that asked for a million is refused.
Asking all at the same time they would leave more, T / (1 + n/16).

Rejected: a fixed share for each root needs a default nobody can justify, and
admission so that the sum fits. A rate that keeps the half for a year is 68 children
a second for the whole VM, which honest forks meet.

Decided by the coordinator: what a domain asked for is compared with what is left
now, not with what was left when it began. The bound gives no fixed share; it says
who is refused first. The host's paths do not look at it.

Cells make no roots with a count of their own (D2), so a hostile tenant needs the
host to start those 81 for it. How many it starts is the host's admission; this
bound does not limit it.

## D2: domains that come from one another share one count

A domain that a cell's promotion makes, one born as a parent ends, and one the
host makes of a cell by `reparent` keep the count of the domain they come from.
It is the same count, not a copy, set in the same step as the domain is born. A
module is a child in its parent's domain, so it is on that count already. No order
of promotions can give a tree more, as there is one number.

A cell cannot move a cell into another domain that exists: `plan_reparent` refuses
it (`Denied`), promoted families included, so no cell changes count at a cell's
request. The host can. What it moves asks on the count of its new domain from then
on, and what it asked before stays where it was counted.

A suspended cell stays in the tree, in its domain, and finds the same count when it
is resumed: suspending gives no new share. A root the host starts, or loads from a
file, has a count of its own. A copy of a root is in that root's domain, on its count.
The count goes with the last domain on it. What was asked stays in `NEXT_ID`, which
never goes down.

Rejected: dividing what is left between the two domains. Each promotion halves the
parent's, so 27 promotions, one after another, leave a parent of 126 million with
none. A supervisor that promotes its workers does that honestly. Giving the unused
part back as the child ends needs a lender, as the CPU weight has.

Decided by the coordinator: one count for each family, not divided.

The price: a promoted cell can use up its former parent's count, as it could before
it was promoted.

**The numbers of a domain are closed too.** Every number a cell causes takes an
identifier counted here, and a domain has as many numbers as T. One child alone can
use up nearly all of them today, for its parent and siblings and for the host's copies. With
this rule a whole family causes at most T/17, 6 % of one domain's numbers. Only the
host's own copies and resumes can bring a domain to its last one then.

## D3: where the count is

A domain's entry gets one more number: its family, the identifier of the first domain
of it. The counts are a table of their own in the tree: family, asked, and how many
domains are on it. A family has an entry from its first request, or from its second
domain, whichever comes first; until then its family is its own identifier and its
count is 0.

So a root that asks for nothing costs one word, and the host's spawn, fork and resume
never look in the table. A request looks up its domain and its family: two binary
searches. If the table has no memory for the first entry, the request is refused with
`ENOMEM`. A parent's end asks for that room before it changes anything, as it does
for the new domains.

Rejected: the count in the domain's own entry. It would go with the first domain that
ends, while others of the family live.

## D4: what the operator sees

- Each refusal leaves a `Tree` record, folded as other denials are.
- One record when three quarters of T are used, written by the first request of a
  cell that finds it so, and never again in that boot. It names the live count that
  asked for most, by a living root on it, how many it asked for, and how many of the
  used ones no live count holds (those of ended domains, and of the host).
  With one hostile root after another it comes at the 23rd.

Both are of the kind `Tree`, told apart by their text. A kind of its own would take a
new version of the control protocol.

## D5: known limit

Hostile roots that the host starts again and again leave about 5 million after 100
(D1). Only 64-bit identifiers end this. They are the key of every table (claims, FP
owner, grants, sockets, tree, page cache) and touch gated paths. They stay open as
the later choice.

A refusal tells a cell something of what other domains asked for, as the one at T did.
It does so once for each family: its count only grows and L only shrinks, so a
refused family stays refused.
