# Explore data

## Why

A chart of an answer has its values in the answer (`draw-answers`, D2): 200 a
series, as a model writes each. The owner asks for charts that are a layer over
data that is already there: a file of the task, one that they give, data that is
still coming, with 50 million rows if need be, looked at by scrolling, by zoom or
by dates, without asking the model again.

## What Changes

- A chart block may name a file and its columns instead of holding values.
- The page shows a summary of the rows that fit its width, and asks for the part
  that is looked at, in the background, as it is looked at.
- An overview below, dates to choose, zoom and other columns, without a model.
- The owner may give `rhizo web` a folder of theirs, to read only.
- A file that grows is followed.

Not here: joining files, formulas over columns, databases and addresses of the
network, files whose rows are not text.

## Impact

- `cli`: a reader of rows, in a confined process of its own, and `GET /rows`.
- The page: a chart over a file. The chat agent: a line of its instructions.
- No change in the kernel, nor in the snapshot format or the control protocol.
