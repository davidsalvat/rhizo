import { type ReactNode, useEffect, useRef, useState } from "react";
import { Unsent } from "./box.tsx";
import { Formatted } from "./formatted.tsx";
import { Beyonds, reason } from "./maker.tsx";
import type { Said, Task, Widening } from "./server.ts";
import type { Store } from "./store.ts";
import { type Answer, blocks, type Step, type Thought, time, type Written } from "./talk.ts";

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
function Turn({ who, children }: { who: "You" | "Agent"; children: ReactNode }) {
  const mine = who === "You";
  return (
    <div
      className={`mb-6 compact:mb-2 compact:flex compact:max-w-none compact:gap-3 compact:rounded-md compact:px-2 compact:py-1 ${
        mine
          ? "ml-auto w-fit max-w-[85%] rounded-lg bg-hover px-3.5 py-2 compact:ml-0 compact:w-auto compact:rounded-l-none compact:border-l-3 compact:border-accent compact:pl-[5px]"
          : ""
      }`}
    >
      <span
        className={`hidden w-11 shrink-0 text-sm/[1.6] compact:block ${mine ? "font-semibold text-accent" : "text-muted"}`}
      >
        {who}
      </span>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

function You({ text, children }: { text: string; children?: ReactNode }) {
  return (
    <Turn who="You">
      <p className="wrap-anywhere whitespace-pre-wrap">{text}</p>
      {children}
    </Turn>
  );
}

/** Turns when what it folds is open. */
function Fold() {
  return (
    <svg
      className="size-3.5 transition-transform duration-150 group-open:rotate-90 motion-reduce:transition-none"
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

/** What the agent did, folded in one line. */
function Steps({ steps }: { steps: Step[] }) {
  return (
    <details className="group text-sm text-muted">
      <Folded>{`${steps.length} ${steps.length === 1 ? "step" : "steps"}`}</Folded>
      {steps.map((step, i) => (
        // They are only added to.
        <pre
          key={i}
          className="my-1 max-h-80 overflow-auto rounded bg-panel px-3 py-2 font-mono text-[13px]/[1.5] text-text"
        >
          {[step.tool, ...step.args.map((l) => `  ${l}`), ...step.result].join("\n")}
        </pre>
      ))}
    </details>
  );
}

/** What the model wrote before it answered: as it was written, and only for
 * who opens it. `now` is how long it has worked, while it thinks. */
function Thinking({ of, now }: { of: Thought; now?: () => number }) {
  const [open, setOpen] = useState(false);
  const { from, to } = of;
  const took = from !== undefined && to !== undefined ? time((to - from) * 1e6) : "";
  return (
    <details className="group text-sm text-muted" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <Folded>
        {now ? (
          <>
            Thinking <Seconds of={() => now() - (from ?? 0)} />
          </>
        ) : (
          ["Thought", took].filter(Boolean).join(" for ")
        )}
      </Folded>
      {open && (
        <div className="mt-1 mb-2 border-l-2 border-line pl-3">
          <p className="mb-1.5">
            What the model wrote before answering. It may be wrong, and it is not the answer.
          </p>
          <p className="wrap-anywhere whitespace-pre-wrap">{of.thought.join("\n")}</p>
        </div>
      )}
    </details>
  );
}

/** How others write the program of a cell: the last that is known of it, and
 * for who opens them all of it, the checks and the program. */
function Writes({ of }: { of: Written }) {
  const pre =
    "my-1 max-h-80 overflow-auto rounded bg-panel px-3 py-2 font-mono text-[13px]/[1.5] text-text";
  return (
    <details className="group text-sm text-muted">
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
      {answer === "no" && <p className="mt-2 text-sm text-muted">You said no.</p>}
      {answer === "late" && (
        <p className="mt-2 text-sm text-muted">Nobody answered in a day: it was not made.</p>
      )}
      {outside && !answer && <Answers of={of} store={store} />}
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

/** How long an answer took, and what of it was the model's. */
function Worked({ end }: { end: Said }) {
  const { total_ns: total = 0, model_ns: model = 0 } = end;
  return (
    <details className="group text-sm text-muted">
      <Folded>Worked {time(total)}</Folded>
      <p className="tabular-nums">
        model {time(model)} · rhizo {time(Math.max(0, total - model))}
      </p>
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

/** What the agent said and did, in its order. `busy` is how long it has
 * worked, while it goes on. */
function Agent({ answer, busy, store }: { answer: Answer; busy?: () => number; store: Store }) {
  const { parts, end } = answer;
  const last = parts.at(-1);
  return (
    <Turn who="Agent">
      <div className="space-y-2 compact:space-y-1">
        {parts.map((part, i) => {
          // They are only added to.
          if ("thought" in part)
            return <Thinking key={i} of={part} now={part === last ? busy : undefined} />;
          if ("proposed" in part) return <Proposed key={i} of={part.proposed} store={store} />;
          if ("steps" in part) return <Steps key={i} steps={part.steps} />;
          if ("written" in part) return <Writes key={i} of={part} />;
          return <Formatted key={i} text={part.text.join("\n").trim()} />;
        })}
        {busy && !(last && "thought" in last) && (
          <Live step={last && "text" in last ? "Writing" : "Thinking"} busy={busy} />
        )}
        {end?.kind === "turn" && <Worked end={end} />}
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
  const view = useRef<HTMLDivElement>(null);
  // What is sent is seen, wherever one was reading. An answer moves nobody.
  useEffect(() => void view.current?.scrollTo(0, 0), [store.sent]);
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
  const again = (line: Said) =>
    task.state === "ended" ? undefined : () => store.say(task.id, line.text);
  const waiting = all.filter((b) => "line" in b && b.line.kind === "waiting");
  const show = (block: (typeof all)[number]) => {
    if ("answer" in block)
      return (
        <Agent
          key={block.answer.n}
          answer={block.answer}
          store={store}
          busy={working && block === open ? busy : undefined}
        />
      );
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
      <You key={line.n} text={line.text}>
        {line.kind === "waiting" && begun && (
          <p className="text-sm text-muted">Waits for the answer before it</p>
        )}
        {line.kind === "unsent" && <Unsent why={line.why ?? ""} again={again(line)} />}
      </You>
    );
  };
  return (
    // Backwards, so that it stays at its end while it grows.
    <div
      ref={view}
      className="flex min-h-0 flex-1 flex-col-reverse overflow-y-auto"
      tabIndex={0}
      role="log"
      aria-label="Conversation"
      // Read out once it is whole, not at each word.
      aria-busy={working}
    >
      <div className="mx-auto mb-auto w-full max-w-3xl px-6 py-3 max-md:px-4 compact:max-w-[52rem] compact:px-4 compact:py-1">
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
          <p className="mb-6 flex items-center gap-2 text-sm text-muted compact:mb-2" role="status">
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
        {mine.map((m) => (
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
      </div>
    </div>
  );
}
