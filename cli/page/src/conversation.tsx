import { type ReactNode, useEffect, useRef, useState } from "react";
import { Unsent } from "./box.tsx";
import { Formatted } from "./formatted.tsx";
import { Beyonds, reason } from "./maker.tsx";
import type { Said, Task, Widening } from "./server.ts";
import type { Store } from "./store.ts";
import { type Answer, blocks, time } from "./talk.ts";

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

/** What the agent did, folded in one line. */
function Steps({ answer }: { answer: Answer }) {
  const { steps, end } = answer;
  if (!steps.length && !end) return null;
  const { total_ns: total = 0, model_ns: model = 0 } = end ?? {};
  const did = steps.length ? `${steps.length} ${steps.length === 1 ? "step" : "steps"}` : "";
  return (
    <details className="group mb-2 text-sm text-muted compact:mb-1">
      <summary className="-mx-1 flex w-fit cursor-pointer items-center gap-1 px-1 hover:text-text">
        <Fold />
        {[end && `Worked ${time(total)}`, did].filter(Boolean).join(" · ")}
      </summary>
      {steps.map((step, i) => (
        // They are only added to.
        <pre
          key={i}
          className="my-1 max-h-80 overflow-auto rounded bg-panel px-3 py-2 font-mono text-[13px]/[1.5] text-text"
        >
          {[step.tool, ...step.args.map((l) => `  ${l}`), ...step.result].join("\n")}
        </pre>
      ))}
      {end && (
        <p className="tabular-nums">
          model {time(model)} · rhizo {time(Math.max(0, total - model))}
        </p>
      )}
    </details>
  );
}

<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6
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
=======
/** What the agent is at, and for how long. */
function Live({ store, task, step }: { store: Store; task: Task; step: string }) {
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
  const [, tick] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => tick((n) => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return (
    <p className="flex items-center gap-2 text-sm text-muted">
      <Mark is="working" />
      {step}
      <time className="tabular-nums">{Math.floor(store.busy(task.id) / 1000)} s</time>
    </p>
  );
}

/** The shape of what comes, seen only when it is late. */
function Shape() {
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
  const last = open && "answer" in open ? open.answer : undefined;
  const begun = lines.some((l) => l.kind !== "waiting");
  const step = !begun ? "Starting" : last?.text.length ? "Writing" : "Thinking";
  const again = (line: Said) =>
    task.state === "ended" ? undefined : () => store.say(task.id, line.text);
  const waiting = all.filter((b) => "line" in b && b.line.kind === "waiting");
  const show = (block: (typeof all)[number]) => {
    if ("answer" in block)
      return (
        <Turn key={block.answer.n} who="Agent">
          <Steps answer={block.answer} />
          <Formatted text={block.answer.text.join("\n").trim()} />
        </Turn>
      );
    const { line } = block;
    if (line.kind === "end")
      return (
        <p key={line.n} className="mb-6 text-sm text-muted">
          Its agent has ended: {line.text}.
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
    >
      <div className="mx-auto mb-auto w-full max-w-3xl px-6 py-3 max-md:px-4 compact:max-w-[52rem] compact:px-4 compact:py-1">
        {(task.cut || talk.cut) && (
          <p className="mb-6 text-sm text-muted">What was said first is not kept.</p>
        )}
        {all.filter((b) => !waiting.includes(b)).map(show)}
        {task.state === "working" && begun && (
          <Turn who="Agent">
            <Live store={store} task={task} step={step} />
          </Turn>
        )}
        {waiting.map(show)}
        {mine.map((m) => (
          <You key={`mine ${m.key}`} text={m.text}>
            <Unsent why={m.failed} again={() => store.say(task.id, m.text, m)} />
          </You>
        ))}
        {task.state === "working" && !begun && (
          <Turn who="Agent">
            <Live store={store} task={task} step={step} />
          </Turn>
        )}
      </div>
    </div>
  );
}
