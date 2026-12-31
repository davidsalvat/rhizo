# Design: cap-asked-children

## D1. The parent's cap
The spec has a child's cap at most its parent's, and the tree refuses a wider
one. "None" is the widest, so a child that named no cap was refused below a
capped parent. It now has the parent's. The parent's own cap counts its whole
subtree, so all its children together with it still get no more than that.

It is set in the one place where a child enters the tree
(`Tree::insert_child`), for requests, modules and `rhizo run` alike. A cap
named above the parent's is refused as before.

A copy the operator makes is its source's sibling and has the source's cap. A
cell loaded from a file enters as any other: without a cap in its placement, it
has its new parent's.

## D2. Later
A cap only narrows. A cell moved below a parent with a lower cap has that one,
and keeps it if it moves again.
