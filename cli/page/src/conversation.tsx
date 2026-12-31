import { Fragment, type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Unsent } from "./box.tsx";
import { Formatted, Thoughts } from "./formatted.tsx";
import { Beyonds, reason } from "./maker.tsx";
import { blocks as marked, outcome, REST } from "./marks.ts";
import { Pictures } from "./picture.tsx";
import type { Level, Said, Task, Widening } from "./server.ts";
import { Ask, Under, useHold } from "./point.tsx";
import { slidesOf } from "./slides.ts";
import { Versions } from "./versions.tsx";
import { Slided } from "./slides.tsx";
import type { Store } from "./store.ts";
import {
  type Answer,
  type Correction,
  blocks,
  failed,
  type Notice,
  type Step,
  type Text,
  type Review,
  type Thought,
  time,
  type Work,
  type Written,
} from "./talk.ts";
import { DRAWN } from "./tied.ts";

/** What a task is doing: a ring while it works, a dot when it has news. */
export function Mark({ is }: { is: "working" | "news" | "" }) {
  if (is === "news") return <i className="mx-px size-2 shrink-0 rounded-full bg-accent" />;
  if (is === "working")
    return (
      <i className="size-2.5 shrink-0 rounded-full border-2 border-accent border-t-hover motion-safe:animate-spin" />
    );
  return <i className="size-2.5 shrink-0" />;
}

/** Something said, by `who` in the compact mode, where nothing else tells. */
function Turn({ who, children }: { who: string; children: ReactNode }) {
  const mine = who !== "Agent";
  return (
    <div
      className={`mb-6 compact:mb-2 compact:flex compact:max-w-none compact:gap-3 compact:rounded-md compact:px-2 compact:py-1 ${
        mine
          ? "ml-auto w-fit max-w-[85%] rounded-lg bg-hover px-3.5 py-2 compact:ml-0 compact:w-auto compact:rounded-l-none compact:border-l-3 compact:border-accent compact:pl-[5px]"
          : ""
      }`}
    >
      <span
        title={who}
        className={`hidden w-11 shrink-0 text-sm/[1.6] truncate compact:block ${mine ? "font-semibold text-accent" : "text-muted"}`}
      >
        {who}
      </span>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

/** What somebody wrote: `who`, if not who looks. */
function You({
  text,
  who = "You",
  children,
}: {
  text: string;
  who?: string;
  children?: ReactNode;
}) {
  return (
    <Turn who={who}>
      {who !== "You" && <p className="text-sm wrap-anywhere text-accent compact:hidden">{who}</p>}
      <p className="wrap-anywhere whitespace-pre-wrap">{text}</p>
      {children}
    </Turn>
  );
}

/** Turns when what it folds is open. */
function Fold() {
  return (
    <svg
      className="size-3.5 transition-transform duration-150 in-[details[open]>summary]:rotate-90 motion-reduce:transition-none"
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="m6 3.5 4.5 4.5L6 12.5" />
    </svg>
  );
}

/** The line that opens what it folds. */
function Folded({ children }: { children: ReactNode }) {
  return (
    <summary className="-mx-1 flex w-fit cursor-pointer items-center gap-1 px-1 hover:text-text">
      <Fold />
      {children}
    </summary>
  );
}

/** All of its text is seen without moving it sideways. */
const PRE = "font-mono text-[13px]/[1.5] font-normal wrap-anywhere whitespace-pre-wrap";

/** What a tool does, while it does and after: any other has its own name. */
const TOOLS = new Map([
  ["run_js", ["Running JavaScript", "JavaScript"]],
  ["run_python", ["Running Python", "Python"]],
  ["read_file", ["Reading a file", "Read a file"]],
  ["write_file", ["Writing a file", "Wrote a file"]],
  ["list_dir", ["Looking in a directory", "Looked in a directory"]],
]);

/** One thing it did: what it was given, and what came of it. */
function Did({ step }: { step: Step }) {
  const fails = failed(step);
  return (
    <li>
      <p className="mb-1 wrap-anywhere">
        {TOOLS.get(step.tool)?.[1] ?? step.tool}
        {fails && <span className="font-semibold text-danger"> · failed</span>}
      </p>
      {step.args.length > 0 && (
        <pre className={`${PRE} rounded-md bg-panel px-3 py-2 text-text`}>
          {step.args.join("\n")}
        </pre>
      )}
      {step.result.length > 0 && (
        <div className={`mt-1 border-l-2 pl-2 ${fails ? "border-danger" : "border-accent"}`}>
          <p className="px-1">{fails ? "Error" : "Result"}</p>
          <pre className={`${PRE} px-1 py-0.5 ${fails ? "text-danger" : "text-text"}`}>
            {step.result.join("\n").trimEnd() || "(empty)"}
          </pre>
        </div>
      )}
    </li>
  );
}

function Thinks({ of }: { of: Thought }) {
  const { thought, from, to } = of;
  const took = from !== undefined && to !== undefined ? time((to - from) * 1e6) : "";
  return (
    <li>
      <p>{["Thought", took].filter(Boolean).join(" for ")}</p>
      <Thoughts text={thought.join("\n")} />
    </li>
  );
}

function Reviews({ of }: { of: Review }) {
  return (
    <li>
      <p>Review of its own work</p>
      <p className="mb-1">
        The agent asked the model to doubt what it had done so far. It may be wrong too.
      </p>
      <Thoughts text={of.review.join("\n")} />
    </li>
  );
}

/** What the agent thought and did before it said something, folded in one
 * line. `busy` is how long it has worked, while it is at this; `end` that of
 * an answer with no other such line. */
function Working({ of, busy, end }: { of: Work; busy?: () => number; end?: Said }) {
  const [open, setOpen] = useState(false);
  const { work } = of;
  const steps = work.filter((w) => "tool" in w);
  const fails = steps.filter(failed).length;
  const last = work.at(-1);
  const now =
    last && "tool" in last && !last.result.length
      ? (TOOLS.get(last.tool)?.[0] ?? `Using ${last.tool}`)
      : last && "review" in last
        ? "Reviewing its work"
        : "Thinking";
  const only = work.length === 1 && last && "thought" in last ? last : undefined;
  const thought = only?.to !== undefined && only.from !== undefined ? only.to - only.from : 0;
  const says = [
    busy ? (
      <>
        {now} <Seconds of={busy} />
      </>
    ) : end ? (
      `Worked ${time(end.total_ns ?? 0)}`
    ) : (
      !steps.length &&
      (last && "review" in last
        ? "Reviewed its work"
        : thought
          ? `Thought for ${time(thought * 1e6)}`
          : "Thought")
    ),
    steps.length > 0 && `${steps.length} ${steps.length === 1 ? "step" : "steps"}`,
    fails > 0 && <span className="text-danger">{fails} failed</span>,
  ].filter(Boolean);
  return (
    <details
      className="text-sm text-muted"
      onToggle={(e) => {
        const { open, firstElementChild: line } = e.currentTarget;
        flushSync(() => setOpen(open));
        // Many steps would push it out of what is seen.
        line!.scrollIntoView({ block: "nearest" });
      }}
    >
      <Folded>
        <span className="min-w-0 wrap-anywhere">
          {says.map((part, i) => (
            <Fragment key={i}>
              {i > 0 && " · "}
              {part}
            </Fragment>
          ))}
        </span>
      </Folded>
      {open && (
        <div className="mt-1 mb-2 border-l-2 border-line pl-3">
          {work.some((w) => "thought" in w) && (
            <p className="mb-2">
              A thought is what the model wrote before answering. It may be wrong, and it is not the
              answer.
            </p>
          )}
          <ol className="space-y-3">
            {work.map((w, i) =>
              // They are only added to.
              "tool" in w ? (
                <Did key={i} step={w} />
              ) : "review" in w ? (
                <Reviews key={i} of={w} />
              ) : (
                <Thinks key={i} of={w} />
              ),
            )}
          </ol>
          {end && <Times end={end} />}
        </div>
      )}
    </details>
  );
}

/** What the agent says of an answer that is not whole. */
function Noticed({ of, again }: { of: Notice; again?: () => void }) {
  const { notice, raw, failed } = of;
  return (
    <div
      className="flex items-baseline gap-2.5 rounded-lg border border-line px-3.5 py-2 text-sm"
      role="note"
    >
      <span className="font-semibold text-danger" aria-hidden="true">
        !
      </span>
      <div className="min-w-0 flex-1 wrap-anywhere">
        <p>
          {notice.charAt(0).toUpperCase() + notice.slice(1).replace(/\.$/, "")}.{" "}
          {failed && again && (
            <button className="cursor-pointer underline" onClick={again}>
              Send again
            </button>
          )}
        </p>
        {raw && (
          <details className="text-muted">
            <Folded>What it said</Folded>
            <pre className={PRE}>{raw}</pre>
          </details>
        )}
      </div>
    </div>
  );
}

/** How others write the program of a cell: the last that is known of it, and
 * for who opens them all of it, the checks and the program. */
function Writes({ of }: { of: Written }) {
  const pre =
    "my-1 max-h-80 overflow-auto rounded bg-panel px-3 py-2 font-mono text-[13px]/[1.5] text-text";
  return (
    <details className="text-sm text-muted">
      <Folded>
        Its program: {of.program ? "every check passed" : of.written.at(-1)?.split("\n")[0]}
      </Folded>
      <pre className={pre}>{of.written.join("\n")}</pre>
      {of.checks && (
        <>
          <p>Its checks, written before it</p>
          <pre className={pre}>{of.checks}</pre>
        </>
      )}
      {of.program && (
        <>
          <p>The program</p>
          <pre className={pre}>{of.program}</pre>
        </>
      )}
    </details>
  );
}

/** A cell the agent proposes. What it gets is for the form's card to say. */
function Proposed({ of, store }: { of: Said; store: Store }) {
  const { sheet, why, text, made, outside, answer } = of;
  const cell = made ?? (typeof answer === "number" ? answer : undefined);
  const title = why
    ? "A cell that is not right yet"
    : cell !== undefined
      ? "A cell that was made"
      : outside && !answer
        ? "It asks for more than the rules allow"
        : "A cell to look at";
  const { guest } = store.server;
  const group = (outside && store.task(of.task)?.group) || "";
  return (
    <div className="rounded-lg border border-line px-3.5 py-2.5">
      <p className="font-semibold wrap-anywhere">
        {title}
        {text && `: ${text}`}
      </p>
      {sheet?.purpose && <p className="wrap-anywhere">{sheet.purpose}</p>}
      {why && <p className="text-sm wrap-anywhere text-danger">{why}</p>}
      {made !== undefined && (
        <p className="text-sm text-muted">Without asking: it is within the rules of its group.</p>
      )}
      {outside && <Beyonds of={outside} />}
      {answer === "no" && (
        <p className="mt-2 text-sm text-muted">{guest ? "The answer was no." : "You said no."}</p>
      )}
      {answer === "late" && (
        <p className="mt-2 text-sm text-muted">Nobody answered in a day: it was not made.</p>
      )}
      {outside && !answer && !guest && <Answers of={of} store={store} />}
      {outside && !answer && guest && (
        <p className="mt-2 text-sm text-muted">It is answered on the server's computer.</p>
      )}
      {(cell !== undefined || !guest) && (
        <button
          className="button mt-2"
          onClick={() => {
            if (cell !== undefined) return store.go(cell);
            if (!sheet) return;
            store.setMaker({ sheet, group });
            store.show("cell");
          }}
        >
          {cell !== undefined
            ? "See what it prints"
            : why
              ? "Go on in the form"
              : outside
                ? "See all it gets"
                : "See what it gets"}
        </button>
      )}
    </div>
  );
}

/** What its owner can say to a sheet that is outside the rules. */
function Answers({ of, store }: { of: Said; store: Store }) {
  const [widening, setWidening] = useState<Widening>();
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState("");
  const { server } = store;
  const { task, n } = of;
  // Once answered, its line comes again and says so.
  const does = async (what: Promise<unknown>) => {
    setBusy(true);
    setWhy("");
    await what.catch((e: unknown) => setWhy(reason(e)));
    setBusy(false);
  };
  return (
    <>
      {widening ? (
        <div role="group" aria-label="Change the rules" className="mt-2 text-sm">
          <p>From now on, for every cell of the group:</p>
          <dl className="my-1 grid grid-cols-[auto_1fr] gap-x-4">
            {widening.rows.map(([name, before, after]) => (
              <div key={name} className="col-span-2 grid grid-cols-subgrid">
                <dt className="text-muted">{name}</dt>
                <dd className="wrap-anywhere whitespace-pre-line">
                  <del className="text-muted">{before}</del>
                  <br />
                  <ins className="no-underline">{after}</ins>
                </dd>
              </div>
            ))}
          </dl>
          <span className="flex flex-wrap gap-2">
            <button className="button" autoFocus onClick={() => setWidening(undefined)}>
              Back
            </button>
            <button
              className="button"
              disabled={busy}
              onClick={() => void does(server.widen(task, n, widening.code))}
            >
              Change the rules and make it
            </button>
          </span>
        </div>
      ) : (
        <div className="mt-2 flex flex-wrap gap-2" role="group" aria-label="Your answer">
          <button
            className="button"
            disabled={busy}
            onClick={() => void does(server.answer(task, n, "once"))}
          >
            Yes, this time
          </button>
          <button
            className="button"
            disabled={busy}
            onClick={() => void does(server.widening(task, n).then(setWidening))}
          >
            Yes, always
          </button>
          <button
            className="button"
            disabled={busy}
            onClick={() => void does(server.answer(task, n, "no"))}
          >
            No
          </button>
        </div>
      )}
      {why && (
        <p className="mt-1 text-sm wrap-anywhere text-danger" role="alert">
          {why}
        </p>
      )}
    </>
  );
}

/** What of the time of an answer was the model's. */
function Times({ end }: { end: Said }) {
  const { total_ns: total = 0, model_ns: model = 0 } = end;
  return (
    <p className="mt-1 tabular-nums">
      model {time(model)} · rhizo {time(Math.max(0, total - model))}
    </p>
  );
}

/** How long an answer took. */
function Worked({ end }: { end: Said }) {
  return (
    <details className="text-sm text-muted">
      <Folded>Worked {time(end.total_ns ?? 0)}</Folded>
      <Times end={end} />
    </details>
  );
}

/** Milliseconds that go on, in seconds. */
function Seconds({ of }: { of: () => number }) {
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return <time className="tabular-nums">{Math.max(0, Math.floor(of() / 1000))} s</time>;
}

/** What the agent is at, and for how long. */
function Live({ step, busy }: { step: string; busy: () => number }) {
  return (
    <p className="flex items-center gap-2 text-sm text-muted">
      <Mark is="working" />
      {step}
      <Seconds of={busy} />
    </p>
  );
}

/** How much `text` is. */
function amount(text: string): string {
  const lines = text.split("\n").filter((l) => l.trim()).length;
  return lines > 1 ? `${lines} lines` : `${text.length.toLocaleString("en")} characters`;
}

/** What the fold of `rest` says that it has. */
function more(rest: string): string {
  const all = marked(rest);
  const drawn = all.filter((b) => b.kind === "code" && DRAWN.includes(b.of));
  const words = all.filter((b) => !drawn.includes(b)).map((b) => b.source);
  const slides = slidesOf(rest, false);
  const much =
    slides && !slides.before ? `${slides.slides.length} slides` : amount(words.join("\n"));
  if (!drawn.length) return `${much} more`;
  const drawing = drawn.length > 1 ? `${drawn.length} drawings` : "a drawing";
  return words.length ? `${much} more, with ${drawing}` : `More, with ${drawing}`;
}

/** What it said. A `quick` reader has all but the first paragraph folded, from
 * when it comes: nothing that was shown is taken away. */
function Says({
  of,
  quick,
  written,
  within,
}: {
  of: Text;
  quick: boolean;
  written: boolean;
  /** Which of the texts of its answer it is. */
  within: string;
}) {
  const text = of.text.join("\n").trim();
  if (of.stopped)
    return (
      <details className="text-sm text-muted">
        <Folded>An answer that was stopped · {amount(text)}</Folded>
        <pre className={`${PRE} mt-1 max-h-80 overflow-y-auto`}>{text}</pre>
      </details>
    );
  const parts = quick ? outcome(text, written) : undefined;
  if (!parts) return <Slided text={text} going={written} within={within} />;
  const [first, rest] = parts;
  return (
    <>
      <Formatted text={first} within={within} />
      <details data-rest className="text-sm text-muted">
        <Folded>{written ? "The rest is being written" : more(rest)}</Folded>
        <div className="mt-2 text-[15px]/[1.6] text-text compact:leading-normal">
          <Slided text={rest} going={written} within={within} />
        </div>
      </details>
    </>
  );
}

/** What was wrong before and what is right: in words and signs, as a colour
 * alone is not seen by all. */
function Corrects({ of }: { of: Correction }) {
  return (
    <div
      id={`said-${of.n}`}
      tabIndex={-1}
      role="note"
      aria-label="Correction"
      className="rounded-lg border border-edge px-3.5 py-2 wrap-anywhere"
    >
      <p className="text-sm font-semibold">≠ Correction</p>
      {of.right === undefined ? (
        <p>{of.correction}</p>
      ) : (
        <>
          <p className="text-muted">
            <span className="text-sm">Before: </span>
            <s>{of.correction}</s>
          </p>
          <p>
            <span className="text-sm">Now: </span>
            <strong>{of.right}</strong>
          </p>
        </>
      )}
    </div>
  );
}

/** Goes to the correction at line `n`. */
function Corrected({ n }: { n: number }) {
  return (
    <button
      className="cursor-pointer text-left text-sm text-muted underline"
      onClick={() => document.getElementById(`said-${n}`)?.focus()}
    >
      ≠ Something said up to here is corrected below
    </button>
  );
}

const QUIET = "cursor-pointer rounded px-1.5 py-0.5 text-muted hover:bg-hover hover:text-text";

/** Asks for the last answer again, with less or with more. */
function Fit({ say, long }: { say: (text: string, level: Level) => void; long: boolean }) {
  return (
    <div className="-ml-1.5 flex gap-1 text-sm">
      {long && (
        <button className={QUIET} onClick={() => say("The same in two sentences", "quick")}>
          Shorter
        </button>
      )}
      <button
        className={QUIET}
        onClick={(e) => {
          // What is there already is asked of nobody.
          const answer = e.currentTarget.closest("[data-answer]");
          const rest = answer?.querySelector<HTMLDetailsElement>("details[data-rest]:not([open])");
          if (!rest) return say("The same with its detail", "detailed");
          rest.open = true;
          rest.querySelector("summary")?.focus();
        }}
      >
        More detail
      </button>
    </div>
  );
}

/** What of an answer can be explained, and what was. The options of one that
 * is not the `latest` show when they are pointed at or reached. */
function Explains({
  of,
  latest,
  task,
  store,
}: {
  of: Said[];
  latest: boolean;
  task: Task;
  store: Store;
}) {
  const [failed, setFailed] = useState<{ what: string; why: string }>();
  const [asked, setAsked] = useState<number[]>([]);
  const made = store.explained(task.id).filter((t) => of.some((o) => o.n === t.explains!.n));
  const left = of.filter((o) => !made.some((t) => t.explains!.n === o.n));
  const ready = task.state === "idle" || task.state === "suspended";
  const hides =
    "[clip-path:inset(50%)] group-hover/turn:[clip-path:none] focus-within:[clip-path:none] [@media(hover:none)]:[clip-path:none]";
  return (
    <>
      {left.length > 0 && task.state !== "ended" && (
        <div
          role="group"
          aria-label="Explain"
          className={`-ml-1.5 flex flex-wrap items-center gap-x-1 text-sm ${latest ? "" : hides}`}
        >
          <span className="px-1.5 text-muted">Explain:</span>
          {left.map((o) => (
            <button
              key={o.n}
              className={`${QUIET} text-left wrap-anywhere underline decoration-line underline-offset-4 disabled:cursor-default disabled:no-underline`}
              disabled={!ready}
              onClick={async () => {
                setFailed(undefined);
                setAsked([...asked, o.n]);
                const why = await store.explain(task.id, o.n);
                if (why) setFailed({ what: o.text, why });
              }}
            >
              {o.text}
            </button>
          ))}
        </div>
      )}
      {failed && (
        <p role="status" className="basis-full text-sm wrap-anywhere">
          Not explained: {failed.why}.{" "}
          <button
            className="cursor-pointer underline underline-offset-4"
            onClick={() => {
              setFailed(undefined);
              void store.say(task.id, `Explain this: ${failed.what}`);
            }}
          >
            Ask it in the conversation
          </button>
        </p>
      )}
      {made.map((t) => (
        <Explained key={t.id} task={t} asked={asked.includes(t.explains!.n)} store={store} />
      ))}
    </>
  );
}

/** What a copy of the agent explained, beside the conversation: open if it was
 * `asked` here, however soon it came. */
function Explained({ task, asked, store }: { task: Task; asked: boolean; store: Store }) {
  const { pinned, given } = task.explains!;
  const working = task.state === "working";
  const [begun] = useState(asked || pinned);
  const [failed, setFailed] = useState<string>();
  const block = useRef<HTMLDetailsElement>(null);
  useEffect(() => void store.ask(task.id));
  useEffect(() => {
    if (store.shows !== task.id) return;
    store.shows = undefined;
    block.current!.open = true;
    block.current!.querySelector("summary")!.focus({ preventScroll: true });
    block.current!.scrollIntoView({ block: "nearest" });
  });
  const all = blocks(store.open(task.id).talk.lines());
  const end = all.findLast((b) => "line" in b && b.line.kind === "end");
  return (
    <details
      ref={block}
      open={begun}
      className={`basis-full border-l-2 pl-3 ${pinned ? "border-accent" : "border-line"}`}
    >
      <Folded>{task.name}</Folded>
      <div className="mt-2 *:mb-2">
        {all.map(
          (b) =>
            "answer" in b && (
              <Agent
                key={b.answer.n}
                answer={b.answer}
                busy={working && !b.answer.end ? () => store.busy(task.id) : undefined}
                store={store}
              />
            ),
        )}
        {working && !all.some((b) => "answer" in b) && (
          <Live step="Thinking" busy={() => store.busy(task.id)} />
        )}
        {end && "line" in end && (
          <p className="text-sm wrap-anywhere text-muted">Its copy ended: {end.line.text}.</p>
        )}
        <p className="-ml-1.5 flex flex-wrap items-center gap-1 text-sm text-muted">
          {given ? (
            <span className="px-1.5">The agent has read this.</span>
          ) : (
            <>
              <button
                className={QUIET}
                aria-pressed={pinned}
                onClick={async () => setFailed(await store.pin(task.id, !pinned))}
              >
                Pin
              </button>
              <button
                className={QUIET}
                onClick={async () => setFailed(await store.delete(task.id))}
              >
                Remove
              </button>
              <span>
                {pinned ? "It goes with your next message." : "The agent does not know of this."}
              </span>
            </>
          )}
        </p>
        {failed && <p className="text-sm text-danger">Not done: {failed}.</p>}
      </div>
    </details>
  );
}

const NOTHING = () => null;

/** What the agent said and did, in its order. `busy` is how long it has
 * worked, while it goes on. */
function Agent({
  answer,
  busy,
  again,
  say,
  store,
  asks,
  under,
  children,
}: {
  answer: Answer;
  busy?: () => number;
  again?: () => void;
  /** Writes to the agent, if this is the last it said. */
  say?: (text: string, level: Level) => void;
  store: Store;
  /** What is selected in it can be asked about. */
  asks?: boolean;
  /** What was explained of the paragraph at a place. */
  under?: (place: string) => ReactNode;
  children?: ReactNode;
}) {
  const { parts, end } = answer;
  const last = parts.at(-1);
  // One line for all it did, with its time, where there is only one.
  const turn = end?.kind === "turn" ? end : undefined;
  const one = parts.filter((p) => "work" in p).length === 1;
  const said = parts.findLast((p) => "text" in p);
  return (
    <Turn who="Agent">
      <div
        data-answer
        data-asks={asks && turn ? turn.n : undefined}
        className="group/turn space-y-2 compact:space-y-1"
      >
        <Under value={under ?? NOTHING}>
          {parts.map((part, i) => {
            // They are only added to.
            if ("work" in part)
              return (
                <Working
                  key={i}
                  of={part}
                  busy={part === last ? busy : undefined}
                  end={one ? turn : undefined}
                />
              );
            if ("notice" in part) return <Noticed key={i} of={part} again={end && again} />;
            if ("correction" in part) return <Corrects key={i} of={part} />;
            if ("proposed" in part) return <Proposed key={i} of={part.proposed} store={store} />;
            if ("written" in part) return <Writes key={i} of={part} />;
            return (
              <Says
                key={i}
                of={part}
                quick={store.level === "quick" && !answer.asked?.detailed}
                written={!!busy && part === last}
                within={String(parts.slice(0, i).filter((p) => "text" in p).length)}
              />
            );
          })}
        </Under>
        {busy && !(last && "work" in last) && (
          <Live step={last && "text" in last ? "Writing" : "Thinking"} busy={busy} />
        )}
        {turn && !one && <Worked end={turn} />}
        {answer.corrected && <Corrected n={answer.corrected} />}
        {/* One row for all that can be asked of it. */}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 *:max-w-full empty:hidden">
          {turn && say && said && !said.stopped && (
            <Fit say={say} long={said.text.join("\n").length > REST} />
          )}
          {children}
        </div>
      </div>
    </Turn>
  );
}

/** Why there is no agent yet, and a way to try again. */
function Unstarted({ store, task }: { store: Store; task: Task }) {
  const [failed, setFailed] = useState<string>();
  return (
    <div className="mb-6 rounded-lg border border-line px-3.5 py-2.5 compact:mb-2" role="status">
      <p className="font-semibold">No agent has started. Your message is kept.</p>
      <div className="first-letter:uppercase">
        <Formatted text={task.why ?? ""} />
      </div>
      <button
        className="button mt-2"
        onClick={async () => setFailed(await store.startAgain(task.id))}
      >
        Try again
      </button>
      {failed && <p className="mt-1 text-sm text-danger">Not tried: {failed}.</p>}
    </div>
  );
}

/** The shape of what comes, seen only when it is late. */
export function Shape() {
  return (
    <div role="status" aria-label="Loading" className="shape mx-auto grid max-w-3xl gap-2.5 p-6">
      {["w-2/5", "w-11/12", "w-4/5", "w-3/5"].map((width) => (
        <i key={width} className={`h-3 rounded bg-hover ${width}`} />
      ))}
    </div>
  );
}

export function Conversation({ store, task }: { store: Store; task: Task }) {
  const { talk, asked, mine } = store.open(task.id);
  const own = mine.filter((m) => !m.told);
  const view = useRef<HTMLDivElement>(null);
  const inside = useRef<HTMLDivElement>(null);
  // What is sent is seen, wherever one was reading. An answer moves nobody.
  useEffect(() => void view.current?.scrollTo(0, 0), [store.sent]);
  const pointed = store.explained(task.id).filter((t) => t.explains!.place);
  const hold = useHold(
    inside,
    pointed.some((t) => t.state === "working"),
  );
  const picture = useCallback(
    (path: string) => store.server.picture(task.id, path),
    [store, task.id],
  );
  const lines = talk.lines();
  if (asked !== "yes" && !lines.length && !mine.length)
    return (
      <div className="flex-1">
        <Shape />
      </div>
    );
  const all = blocks(lines);
  const open = all.findLast((b) => "answer" in b && !b.answer.end);
  const begun = lines.some((l) => l.kind !== "waiting");
  const working = task.state === "working";
  const busy = () => store.busy(task.id);
  const say = (text: string, level: Level) => void store.say(task.id, text, undefined, level);
  const again = (line: Said) =>
    task.state === "ended"
      ? undefined
      : () => say(line.text, line.detailed ? "detailed" : store.level);
  const latest = all.findLast((b) => "answer" in b);
  const asks = task.state === "idle" && !task.made && !task.designer && !task.aside;
  const waiting = all.filter((b) => "line" in b && b.line.kind === "waiting");
  const show = (block: (typeof all)[number]) => {
    if ("answer" in block) {
      const { asked } = block.answer;
      return (
        <Agent
          again={asked && again(asked)}
          key={block.answer.n}
          answer={block.answer}
          store={store}
          say={block === latest && asks ? say : undefined}
          asks={!task.made && !task.designer && task.state !== "ended"}
          under={(place) =>
            pointed
              .filter(({ explains: of }) => of!.n === block.answer.end?.n)
              .filter(({ explains: of }) => of!.place!.split(".")[0] === place)
              .map((t) => <Explained key={t.id} task={t} asked={false} store={store} />)
          }
          busy={working && block === open ? busy : undefined}
        >
          {block.answer.explains && block.answer.end && (
            <Explains
              of={block.answer.explains}
              latest={block === latest}
              task={task}
              store={store}
            />
          )}
        </Agent>
      );
    }
    const { line } = block;
    if (line.kind === "end")
      return (
        <p key={line.n} className="mb-6 text-sm text-muted">
          Its agent has ended: {line.text}.
        </p>
      );
    if (line.kind === "stopped")
      return (
        <p key={line.n} className="mb-6 text-sm text-muted compact:mb-3">
          Stopped. The conversation and its files are as they were before that message.
          {!task.bare &&
            !task.keeps &&
            " What snippets kept, variables and files of their own, is gone."}{" "}
          What it did outside its cell stays done.
        </p>
      );
    if (line.kind === "model")
      return (
        <p key={line.n} className="mb-6 text-sm wrap-anywhere text-muted compact:mb-3">
          From here on, {line.text} answers.
        </p>
      );
    return (
      <You key={line.n} text={line.text} who={store.who(line.by)}>
        {line.kind === "waiting" && begun && (
          <p className="text-sm text-muted">Waits for the answer before it</p>
        )}
        {line.kind === "unsent" && <Unsent why={line.why ?? ""} again={again(line)} />}
      </You>
    );
  };
  return (
    <Pictures value={picture}>
      <Versions key={task.id}>
        {/* Backwards, so that it stays at its end while it grows. */}
        <div
          ref={view}
          className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto"
          tabIndex={0}
          role="log"
          aria-label="Conversation"
          // Read out once it is whole, not at each word.
          aria-busy={working}
        >
          <div
            ref={inside}
            className="relative mx-auto mb-auto w-full max-w-3xl px-6 py-3 max-md:px-4 compact:max-w-[52rem] compact:px-4 compact:py-1"
          >
            {(task.cut || talk.cut) && (
              <p className="mb-6 text-sm text-muted">What was said first is not kept.</p>
            )}
            {all.filter((b) => !waiting.includes(b)).map(show)}
            {working && begun && !open && (
              <Turn who="Agent">
                <Live step={task.made ? "Running" : "Thinking"} busy={busy} />
              </Turn>
            )}
            {task.writing && (
              <p
                className="mb-6 flex items-center gap-2 text-sm text-muted compact:mb-2"
                role="status"
              >
                <Mark is="working" />
                Its program is being written and tested
              </p>
            )}
            {working && task.no_stop && (
              <p className="mb-6 text-sm wrap-anywhere text-muted compact:mb-3">
                This answer cannot be stopped: {task.no_stop}. Only deleting the task ends it.
              </p>
            )}
            {waiting.map(show)}
            {own.map((m) => (
              <You key={`mine ${m.key}`} text={m.text}>
                <Unsent why={m.failed} again={() => store.say(task.id, m.text, m)} />
              </You>
            ))}
            {task.state === "unstarted" && <Unstarted store={store} task={task} />}
            {working && !begun && (
              <Turn who="Agent">
                <Live step="Starting" busy={busy} />
              </Turn>
            )}
            <Ask id={task.id} inside={inside} hold={hold} store={store} />
          </div>
        </div>
      </Versions>
    </Pictures>
  );
}
