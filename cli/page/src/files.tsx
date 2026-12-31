import { memo, useEffect, useMemo, useState } from "react";
import { Shape } from "./conversation.tsx";
import { compare, lines, parts, type Row } from "./diff.ts";
import { reason } from "./maker.tsx";
import { type Note, place, written } from "./notes.ts";
import type { Both, File, Files as List, Task } from "./server.ts";
import type { Store } from "./store.ts";

/** Most rows drawn of a file: a browser slows down with more. */
const MOST = 2000;

const NOTE = "text-sm text-muted";

/** The files of a task's cell, and what changed since it began. */
export function Files({ store, task }: { store: Store; task: Task }) {
  const [list, setList] = useState<List>();
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  const works = task.state === "working";
  // Read between turns, when the agent writes nothing, or when asked.
  useEffect(() => {
    if (works && !again) return;
    let over = false;
    store.server.files(task.id).then(
      (list) => {
        if (over) return;
        setList(list);
        setFailed("");
      },
      (e: unknown) => over || setFailed(reason(e)),
    );
    return () => void (over = true);
  }, [store, task.id, task.answer, task.state, works, again]);

  const shown = list?.files.filter((f) => f.change || f.kind !== "directory") ?? [];
  const changed = shown.filter((f) => f.change);
  const others = shown.filter((f) => !f.change);
  const rows = (files: File[]) => (
    <ul className="mb-4">
      {files.map((file) => (
        // What was open is read again once the task answered.
        <Entry key={`${file.at} ${task.answer} ${again}`} store={store} task={task} file={file} />
      ))}
    </ul>
  );
  return (
    <>
      <section
        className="min-h-0 flex-1 overflow-y-auto px-6 pb-4 max-md:px-4 compact:px-4"
        aria-label="Files"
      >
        <div className="mx-auto max-w-5xl">
          <div className="mb-3 flex flex-wrap items-center gap-3">
            <p className={`${NOTE} min-w-52 flex-1`}>
              The files of its agent.
              {!task.bare && " What snippets write is in a cell of their own, and is not here."}
              {works && " It is working: they may change."}
              {!task.aside && " Press the number of a line to write a note on it."}
            </p>
            <button className="button" onClick={() => setAgain(again + 1)}>
              Read again
            </button>
          </div>
          {failed && (
            <p className="mb-3 text-sm text-danger" role="alert">
              Not read: {failed}.
            </p>
          )}
          {list ? (
            <>
              {list.why ? (
                <p className="mb-3 text-sm">What changed cannot be told: {list.why}.</p>
              ) : (
                <>
                  <h2 className="mb-1 text-sm font-semibold">Changed since it began</h2>
                  {changed.length ? rows(changed) : <p className={`${NOTE} mb-4`}>Nothing.</p>}
                </>
              )}
              <h2 className="mb-1 text-sm font-semibold">{list.why ? "Files" : "As they were"}</h2>
              {others.length ? rows(others) : <p className={NOTE}>None.</p>}
              {list.more && <p className={NOTE}>It has more files than are listed.</p>}
            </>
          ) : (
            !failed && (works && !again ? <p className={NOTE}>Read once it ends.</p> : <Shape />)
          )}
        </div>
      </section>
      <Notes store={store} task={task} />
    </>
  );
}

/** The notes written, wherever their lines are now, and the way to send them. */
function Notes({ store, task }: { store: Store; task: Task }) {
  const notes = written(store.open(task.id).notes);
  if (!notes.length) return null;
  return (
    <section
      className="mx-auto mb-2 w-[calc(100%-2rem)] max-w-[46rem] rounded-lg border border-line px-3 py-2 text-sm"
      aria-label="Your notes"
    >
      <ul className="max-h-40 overflow-y-auto">
        {notes.map((note) => (
          <li key={`${note.at} ${note.of} ${note.n} ${note.line}`} className="flex gap-3 py-0.5">
            <span className="min-w-0 flex-1 wrap-anywhere">
              <span className="font-mono text-[13px]">{place(note)}</span>: {note.text}
            </span>
            <button
              className="shrink-0 cursor-pointer self-start text-muted underline hover:text-text"
              aria-label={`Remove the note on ${place(note)}`}
              onClick={() => store.forget(task.id, note)}
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
      <button className="button mt-1.5" onClick={() => store.sendNotes(task.id)}>
        {notes.length === 1 ? "Send the note" : `Send ${notes.length} notes as one message`}
      </button>
    </section>
  );
}

const KINDS = {
  file: "",
  directory: "a directory",
  link: "a link, not followed",
  other: "no file",
  mount: "not its own: not read",
};

function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} ${bytes === 1 ? "byte" : "bytes"}`;
  const [of, unit] = bytes < 1 << 20 ? [1024, "KiB"] : [1 << 20, "MiB"];
  return `${(bytes / of).toFixed(1)} ${unit}`;
}

/** A file, which shows what is in it once opened. */
function Entry({ store, task, file }: { store: Store; task: Task; file: File }) {
  const [both, setBoth] = useState<Both>();
  const [failed, setFailed] = useState("");
  const says = [
    file.change,
    KINDS[file.kind],
    file.size === null || file.change === "removed" ? "" : size(file.size),
  ];
  const line = (
    <span className="flex min-w-0 flex-1 items-baseline gap-3">
      <span className="min-w-0 flex-1 wrap-anywhere font-mono text-[13px]">{file.path}</span>
      <span className="shrink-0 text-[13px] text-muted">{says.filter(Boolean).join(", ")}</span>
    </span>
  );
  if (file.kind !== "file") return <li className="flex px-2 py-1 pl-6">{line}</li>;
  const read = () => {
    if (both) return;
    setFailed("");
    store.server.file(task.id, file.at).then(setBoth, (e: unknown) => setFailed(reason(e)));
  };
  return (
    <li>
      <details className="group" onToggle={(e) => e.currentTarget.open && read()}>
        <summary className="flex cursor-pointer items-baseline gap-2 rounded px-2 py-1 hover:bg-hover">
          <i
            className="size-1.5 shrink-0 -translate-y-0.5 rotate-45 border-t-2 border-r-2 border-edge group-open:rotate-135"
            aria-hidden="true"
          />
          {line}
        </summary>
        {failed && (
          <p className="px-6 py-1 text-sm text-danger" role="alert">
            Not read: {failed}.
          </p>
        )}
        {both && <Content store={store} task={task} file={file} both={both} />}
      </details>
    </li>
  );
}

function Content(props: { store: Store; task: Task; file: File; both: Both }) {
  const { store, task, file, both } = props;
  const { was } = both;
  const is = file.change === "removed" ? null : both.is;
  const [all, setAll] = useState(false);
  const changed = file.change === "changed" && was?.text !== undefined;
  const rows = useMemo((): Row[] => {
    if (is?.text !== undefined && changed) return compare(was.text!, is.text);
    // One side alone.
    const same = !file.change;
    const side = is ? "is" : "was";
    const text = (is ?? was)?.text ?? "";
    return lines(text).map((text, i) => ({ [side]: { n: i + 1, text }, same }));
  }, [file.change, changed, was, is]);

  const why = is?.why ?? was?.why;
  if (why)
    return (
      <p className={`${NOTE} px-6 py-1`}>
        {file.change === "changed" && "It changed. "}Not shown: {why}.
      </p>
    );
  const two = changed;
  const pieces = two && !all ? parts(rows) : [{ rows, apart: false }];
  const notes = store.open(task.id).notes.filter((n) => n.at === file.at);
  let room = MOST;
  return (
    <div className="my-1 overflow-hidden rounded border border-line bg-panel py-1 font-mono text-[13px]/[1.5]">
      {two && (
        <div className="mb-1 grid grid-cols-2 border-b border-line px-2 pb-1 font-sans text-muted max-md:hidden">
          <span>Before</span>
          <span>Now</span>
        </div>
      )}
      {pieces.map((piece, i) => {
        if (piece.apart)
          return (
            <button
              key={i}
              className="block w-full cursor-pointer px-2 py-0.5 text-left font-sans text-muted hover:bg-hover hover:text-text"
              onClick={() => setAll(true)}
            >
              {piece.rows.length === 1 ? "1 line" : `${piece.rows.length} lines`} as before: show
              all
            </button>
          );
        const here = piece.rows.slice(0, room);
        room -= here.length;
        return here.map((row, j) => {
          const on = (of: "was" | "is") => {
            const line = row[of];
            return notes.find((n) => n.of === of && n.n === line?.n && n.line === line.text);
          };
          return (
            <Lines
              key={`${i} ${j}`}
              {...{ store, row, two, file }}
              task={task.aside ? undefined : task.id}
              was={on("was")}
              is={on("is")}
            />
          );
        });
      })}
      {!rows.length && <p className="px-2 font-sans text-muted">It is empty.</p>}
      {room === 0 && <p className="px-2 font-sans text-muted">The rest is not shown.</p>}
    </div>
  );
}

/** A line as it was and as it is, on a narrow page one below the other, and
 * the notes on it. Those of a long file are drawn again only if they change. */
const Lines = memo(function Lines(props: {
  store: Store;
  /** The task that notes are for, if it can get them. */
  task?: number;
  file: File;
  row: Row;
  two: boolean;
  was?: Note;
  is?: Note;
}) {
  const { store, task, file, row, two } = props;
  const begin = (of: "was" | "is") => {
    const { n, text } = row[of]!;
    if (!props[of])
      store.note(task!, { at: file.at, path: file.path, of, n, line: text, text: "" });
  };
  const side = (of: "was" | "is") => {
    const line = row[of];
    const sign = row.same || !line ? "" : of === "was" ? "−" : "+";
    // On a narrow page a line that stayed is there once.
    const once = !line || (row.same && of === "was") ? "max-md:hidden" : "";
    return (
      <div
        className={`flex min-w-0 ${sign ? "bg-hover" : ""} ${two ? once : ""}`}
        data-side={line && of}
      >
        {/* One that stayed is the same line on both sides. */}
        {line && task !== undefined && !(row.same && of === "was") ? (
          <button
            className="w-10 shrink-0 cursor-pointer pr-2 text-right text-muted select-none hover:text-accent hover:underline"
            aria-label={`Note on line ${line.n}${of === "was" ? " as it was" : ""}`}
            onClick={() => begin(of)}
          >
            {line.n}
          </button>
        ) : (
          <span className="w-10 shrink-0 pr-2 text-right text-muted select-none">{line?.n}</span>
        )}
        <span
          className={`w-4 shrink-0 font-semibold select-none ${of === "was" ? "text-danger" : "text-accent"}`}
        >
          {sign}
        </span>
        <span className="min-w-0 flex-1 pr-2 wrap-anywhere whitespace-pre-wrap">{line?.text}</span>
      </div>
    );
  };
  const notes = [props.was, props.is].filter((note) => note !== undefined);
  return (
    <>
      {two ? (
        <div className="grid md:grid-cols-2">
          {side("was")}
          {side("is")}
        </div>
      ) : (
        side(row.is ? "is" : "was")
      )}
      {task !== undefined &&
        notes.map((note) => <Write key={note.of} store={store} task={task} note={note} />)}
    </>
  );
});

/** Where a note is written, under its line. */
function Write({ store, task, note }: { store: Store; task: number; note: Note }) {
  return (
    <div className="flex items-end gap-2 px-2 py-1 pl-14 font-sans">
      <textarea
        className="field-sizing-content max-h-40 min-h-8 flex-1 resize-none rounded border border-line bg-bg px-2 py-1 text-sm outline-none focus:border-edge max-md:text-base"
        rows={1}
        // It was asked for just now.
        autoFocus={!note.text}
        aria-label={`Note on ${place(note)}`}
        placeholder="What should change here?"
        value={note.text}
        onChange={(e) => store.note(task, { ...note, text: e.target.value })}
      />
      <button className="button" onClick={() => store.forget(task, note)}>
        Remove
      </button>
    </div>
  );
}
