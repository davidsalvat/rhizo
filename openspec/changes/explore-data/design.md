# Design

## D1. Rows stay where they are

The page never gets the rows: a screen has about 800 places across. It asks for
a range, and gets for each place the least, the most, the sum and the count of
its rows. A line is drawn with the band between least and most, so that one high
value among millions is not lost, which taking one row in each thousand would do.

## D2. One pass, a small index

The reader goes through the file once and keeps, for each 1,024 rows, where they
begin in the file, the first value of the axis, and each column's least, most,
sum and count. A view of many rows is answered from the index; a view of few reads
only those rows again.

Tried on 31 December 2026 with a program of 14 lines, on the shared 4-CPU
machine of development with others at work, best of five for the views. The file
had 50 million rows of a time and a value, 810 MB, and was in the page cache:

| | |
|---|---|
| The one pass | 3.1 s |
| The index | 2.3 MB |
| All the rows, 800 places | 0.30 ms |
| A tenth of them | 0.014 ms |
| One hour, read again from the file | 0.21 ms |

It does not say how long a slow disk takes, nor quoted text, nor many columns:
1.1 measures them before the rest is built.

While the pass goes on the page draws what there is, and says how far it is.

## D3. Where rows come from

1. **In the answer**, as now. Nothing changes for what is small.
2. **A file of the task**, read from the cell in pieces, as `GET /files` does. A
   cell holds 256 MiB of files: about 15 million rows as above.
3. **A folder of the owner's**, given with `rhizo web --data FOLDER`: read only,
   no link out of it followed, and nothing of it reaches a cell. This is the way
   to 50 million rows. Only sessions of this computer see it, unless the owner
   says otherwise.
4. **A file that grows**: what is new is added to the index, and a view that is
   at its end moves with it.

The agent is told the names of the files, their columns with the kind of each,
how many rows there are, and the least and the most: enough to write the block.
The rows themselves are not in its context. With a hosted model even names leave
the computer, so the owner is asked once a folder.

## D4. The block

```json
{"type": "line", "title": "Visits", "file": "/out/visits.csv", "x": "time",
 "series": [{"name": "Visits", "column": "value", "as": "sum"}]}
```

`as` is `sum`, `mean`, `least`, `most` or `count`. A column that the file has not
got, or a file that is not there, says so in the place of the chart. The kinds are
those of `draw-answers`: bars, lines, points, and maps of two columns.

## D5. In the page

- Drag over the chart to see that part nearer; the wheel with Ctrl, two fingers
  or `+` and `-` do too. A thin strip below shows all the rows and which are in
  view, and is moved along. A time axis has two dates to choose.
- The drawing of before stays, stretched, until the new one comes: nothing
  blinks. A request that is no longer needed is given up. Views once seen are
  kept, up to 8 MiB.
- These show when one is at the chart, as its other buttons do. A small chart
  stays small.
- "Ask about this part" sends the range and its summary to the model, not rows.

## D6. Who reads

Files of cells and of others are hostile. The reader is a process of its own,
confined as the reader of image layers is: no network, no files but the one it
is given open, and bounds of memory and time. Text of columns is shown as text.
Bounds to begin with: 64 columns, 1 MiB a row, and 256 MiB for all
indices, the oldest given up first.

Rows are in the order of their axis, or they are not: up to 5 million are put in
order in memory, and beyond that the page says that the file has to be in order.
Names as an axis (countries, pages) are grouped in the pass, up to 10,000.

## Order

After #1437 and the charts that mix kinds. 1.1 first, as it may change D2.
