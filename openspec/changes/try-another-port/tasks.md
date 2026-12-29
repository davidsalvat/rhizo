# Tasks

- [x] 1.1 A connection we reset while it opens starts again from another card port (D1, D2). Verify with host tests, the first and the third seen failing before: a peer that holds one port or two and a connection open after a round trip more for each, with the same local port and one socket; the port left not taken by the next 1,000 connections; a peer that holds every port gets three tries and the cell `ETIMEDOUT` after 20 s; resets and ICMP errors from outside start none
- [x] 1.2 The fuzzer of hostile frames sends acknowledgements of nothing we sent to a connection that opens, and checks that it tries three ports at most
