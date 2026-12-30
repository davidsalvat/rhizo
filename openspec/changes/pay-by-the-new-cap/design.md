# Design: pay-by-the-new-cap

## D1: the new cap comes with the debt
`Fair::hand_down` already gets the new budget of each kept cell. It now gives it
to a record that is there, as a new value of the cap does, by one function for
both: the periods up to now are paid by the old budget, the new one is set, and
a stop is computed again. That is done before the part is looked at, so a cell
that gets no part, or owes more itself, pays by its new cap too. The new value
that comes with the shares then changes nothing.

A kept cell's new cap is the smaller of its own and its parts, so a stop only
gets longer here, and no sleeping cell has to be looked at sooner. The
scheduler's crate does not count on that: it notes a stop that ends sooner, as
for any new value.

A kept cell without a cap of its own has no record to change. It stays within
the ended cell's cap, which it names until the shares are computed.
