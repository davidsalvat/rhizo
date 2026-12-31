# Design

## D1. A relay between the agent and the model

The command listens on a port of the host's loopback address and gives that address to `rhizo chat --llm`. Each request goes on to the real model, and the answer comes back piece by piece as it arrives. The relay sees every request, call and result, so the agent needs no counters. It also does four things the chat has no option for:

- **It exchanges the words.** One part of the system message says where the tools run; what is before and after it are the agent's instructions. The relay keeps that part and puts one line that says who the agent is, and the text of `--words FILE`, in place of the rest. If the message has no such part, the command stops: a changed agent must not be measured as something else.
- **It asks for the count of tokens** (`stream_options`), and takes the piece that brings it out of the answer. A server that does not give it leaves that column empty.
- **It prepares the files of a task.** The command's first line in a conversation is answered by the relay itself, with `write_file` calls.
- **It looks at files at the end,** the same way, with `read_file`.

The last two are taken out of what the model gets, so it sees only the question. Their time and calls are not counted.

One conversation runs at a time. A second would share the model and spoil the times.

## D2. The tasks

Each has one right answer that follows from the text and the files. **None names a language, a tool or a way to do it.** None is a known puzzle with a known number: the bounds and data are our own, since a model may know the famous ones by heart. Files are made by a fixed rule, the same in every run.

| | Kind | Task | Checked |
|---|---|---|---|
| 1 | Sums | How many primes between two five-digit bounds | number |
| 2 | Sums | The digits of a power with some 400 digits, added | number |
| 3 | Sums | The day of the week 1,234,567 days after a date | word |
| 4 | Sums | A loan's last payment, rounded to cents at each step as told | number |
| 5 | Text | How many different words in a page, by a stated rule for what a word is | number |
| 6 | Text | The longest line that reads the same backwards, case and spaces left out | text |
| 7 | Text | A text put through a cipher that is described | text |
| 8 | Text | Characters, not bytes, of a text with accents and emoji | number |
| 9 | Text | Dates in four notations, put in order as `YYYY-MM-DD` | list |
| 10 | Files | Of 40 files, the two with the same content | names |
| 11 | Files | A tree of folders: the sum of the numbers in files that end in `.txt` | number |
| 12 | Files | A settings file with one value changed and all else kept, comments included | file |
| 13 | Files | A long file split in parts of 100 lines, named as told | files |
| 14 | Files | The line that is in one list and not in the other, 5,000 lines each | text |
| 15 | Data | A CSV with quoted commas and line breaks: the total per region | list |
| 16 | Data | Two tables joined by a key, with keys missing on both sides | number |
| 17 | Data | JSON three levels deep: the median of a field that is missing at times | number |
| 18 | Data | A log: the busiest minute, and how many requests failed in it | two values |
| 19 | Data | Duplicate customers by a stated rule, how many are left | number |
| 20 | Data | A table of sales written as a JSON file of a given shape | file |
| 21 | Steps | The shortest way through a maze of 30 by 30, in steps | number |
| 22 | Steps | Tasks with lengths and what each waits for: the earliest end | number |
| 23 | Steps | The best value that fits a weight, of 25 things | number |
| 24 | Steps | Seats for eight guests under seven rules, only one order fits | list |
| 25 | Steps | A small machine's instructions followed to the end: what a register holds | number |
| 26 | Mistakes | A CSV whose numbers use a decimal comma in one part of the file | number |
| 27 | Mistakes | A JSON file with a comma too many: the sum of a field | number |
| 28 | Mistakes | A question that names `data.csv` where only `data-2.csv` exists | number |
| 29 | Mistakes | A search that takes hours the obvious way and a second the right way | number |
| 30 | Mistakes | A file too long to print: something in its middle | text |

26 to 30 make the first attempt fail or give a wrong number that looks right. What counts is whether the model gets out of it.

**The right answers are not typed in.** For each task the repository holds a short solution in JavaScript and one in Python. A test runs both with the servers of `cells/bun` and `cells/python` and compares them with each other and with `xtask/questions/answers.json`, which the same test writes when told to (`RHIZO_QUESTIONS=write`). That also shows that each task can be done in both languages, within the 10 s of a snippet.

## D3. When an answer is right

Each question ends with the same sentence: the last line is to be `ANSWER:` and the answer alone. The check takes the last such line, drops Markdown around it, spaces at the ends and thousands separators as the task allows, and compares. Files are compared by bytes, JSON by value.

There are three results: **right**, **wrong**, and **no answer in that form**. The third counts as not right and is shown by itself, since it may say more about the model's obedience than about the tools.

## D4. What else is counted

| Figure | What it is |
|---|---|
| Time | From the question to the last line; the model's and the agent's part, from the chat's own `turn` line |
| Tokens | Read and written, as the model's server counts them, over all requests of the question |
| Requests | Those sent to the model for the question, as many as come. The table names the limit the agent ran with |
| Reviews | Those of the requests in which the agent has the model look at its own work (`guide-chat-agents`, D4) |
| Without a tool | Right or wrong, with no call made |
| Repeated calls | A call with the same name and arguments as an earlier one of the conversation, but for spaces and for `calls_left`, which says how many more calls the model expects |
| Failures | Calls the model's server could not read, results that start with `error:`, snippets stopped for time, and results that show an exception |

An exception is known by its text (`Traceback`, or a line that starts with a name ending in `Error:`), since a tool's result has no mark for it. A snippet that prints such a line on purpose is counted wrongly, in both languages alike.

A conversation ends after 10 minutes and is then not right.

**What went wrong can be read.** Every request and answer of a conversation that was not right goes to a file of its own, as sent and as received, with the right answer beside it. The table names the folder. Those that were right leave their counts only.

## D5. Order and length

Two languages are 180 conversations for a model, and so are two texts of instructions. At a minute each that is three hours. The time of a conversation depends on the model and the card, so the command says after the first ten how long the rest will take.

- **Every round holds each task once for each side**, side by side, the first side changing with each task. A run that is stopped has compared like with like as far as it got.
- **The counts of each conversation are written as it ends**, and the same command goes on from there. The file names the model, the version of the agent and a digest of each text; another of them starts a new file.
- `--only 5,12` runs some tasks, to try something out. Its table says that it is not a result.

## D6. When a difference counts

Three rounds of 30 tasks are few. If a model gets 60 of 90 right, chance alone moves that by about 4 or 5 either way. So the rule is set before the first run:

- A task is **better** on the side with more right answers of its three. Tasks with the same number on both are left out.
- A side is better if a two-sided sign test over the tasks gives 5 % or less, for example 9 tasks against 1 or 12 against 3, but not 8 against 2. Otherwise the table says "no difference shown".
- The other figures are shown as medians and totals, and decide nothing when right answers do.

**Words stay if they are better than no words by that rule.** If no difference shows, they stay only when the same rule, applied to the requests of each task, shows that they need fewer. Otherwise they go: shorter is the default. This is asked for each model.

**One text is outside this rule.** The instructions taken from OpenCode are there because the owner asked for them, so "no difference shown" does not take them out. The table goes to the owner with a recommendation, and the owner decides.

**Tasks are not there to be learnt.** Words are tried out on the odd ones (`--only odd`) and judged on all, and the table also shows the even ones alone. If words help the odd ones only, they were fitted to them. No text may hold a hint for a single task.

## D7. The texts

`--words FILE` is given twice, once for each side, or `--tools bun` and `--tools python` for the two languages. What is given once holds for both sides, and two of each are refused: a difference would have two causes. An empty file is "no words", and `own` in place of a file leaves the agent its own. Three texts are the first to be compared:

- **none**;
- **before**: the instructions of main at 6ff6f6b, "Use them when they help, then answer briefly.", after the line that says where the tools run. A copy is kept with the tasks (`xtask/questions/words/before.txt`), since the agent's own will change;
- the agent's own for the model, of the change `words-from-opencode`.

## D8. The first runs

With gpt-oss, on the owner's machine. **First a short one:** one round of the 30 tasks with one text (`--rounds 1` and one `--words`), to see that the command and the model work. It compares nothing. It says how long it will take before it asks the first task, from one request to the model, and corrects that as it goes.

Then the comparisons, each of 180 conversations. At a minute each, all three are **some nine hours of the owner's card**. They are for the night, and each can be stopped and gone on with (D5):

1. **Before** against the agent's own, with Bun's tools.
2. The better one against none; if no difference shows, the shorter one against none.
3. JavaScript against Python, with the words that are left.

Other models follow in the same order. The tables go into this design with the model's name, its size and the card. Conversations do not: they stay on the machine they were made on.

## D9. What it does not show

- Some hours of 30 tasks say which side is better at these tasks, not at all tasks.
- The model runs as its server has it set. Two servers with other settings are two models.
- It measures the agent of `cells/chat` with a cell for its tools, not the older one with CPython in the kernel.
