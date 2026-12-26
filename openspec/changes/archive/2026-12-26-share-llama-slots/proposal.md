# Share a local server's slots between domains

## Why

A `llama-server` has a few slots, and each keeps the KV of one context. The
broker gives a request the slot that already holds most of its context, or
else the one unused for longest, whoever holds it. So a domain with more
unlike contexts than slots takes them all, and every other domain then
computes its whole context at each turn (#607). No domain learns what
another sent, but one makes the others pay.

## What Changes

- A domain that needs another slot while others have sessions on the server
  takes one from its own, once it holds its equal share of them.
- Below its share, it takes one from a domain above its share.
- A domain alone keeps using every slot. So does one whose neighbours need
  few: a slot changes hands only when another domain asks for one.
- The slots of a domain whose sessions all ended go first.

## Impact

- `cli/src/accel/llama.rs`: which slot a request gets.
- A domain with more contexts than its share computes more, and only it.
