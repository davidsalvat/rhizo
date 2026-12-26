## MODIFIED Requirements

### Requirement: Free heap pages go back
The kernel heap SHALL give back to the frame allocator each page of its
small-block classes whose blocks are all free, once its class pages hold
at least 1 MiB and, since it last did, either its live allocations have
fallen to half the most it counted or its class pages have doubled, checked
when a cell ends; allocating and freeing a block SHALL do no more work than
before.

#### Scenario: Memory back after a spike
- **WHEN** idle cells are forked until memory runs out, so the heap grows by several MiB for their kernel records, and every cell then ends
- **THEN** the heap holds at most 2 MiB more than before the cells were forked

#### Scenario: A page with a live block stays
- **WHEN** every block of a page but one is freed and the heap trims
- **THEN** that page is kept, its live block unchanged, and its free blocks are reused before any new page

## ADDED Requirements

### Requirement: Idle heap pages keep no 2 MiB page away
A kernel heap below 1 MiB SHALL give its wholly free pages back when a 2 MiB
page is asked for and none is free, before 4 KiB pages are used instead, and
not again until its class pages have grown by an eighth or an eighth of its
live allocations, at least 16, are gone. Taking a 2 MiB page that is free
SHALL do no more work than before.

#### Scenario: Whole blocks after a cell filled memory
- **WHEN** a cell writes a file until it is refused, with no memory limit or with half of what is free, and ends
- **THEN** as many 2 MiB pages can be had as before it started, but for two at most
