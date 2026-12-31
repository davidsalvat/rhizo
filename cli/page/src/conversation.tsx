import { type ReactNode, useEffect, useRef, useState } from "react";
import { Unsent } from "./box.tsx";
import { Formatted } from "./formatted.tsx";
import type { Said, Task } from "./server.ts";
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

/** What the agent is at, and for how long. */
function Live({ store, task, step }: { store: Store; task: Task; step: string }) {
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
        {task.state === "unstarted" && <Unstarted store={store} task={task} />}
        {task.state === "working" && !begun && (
          <Turn who="Agent">
            <Live store={store} task={task} step={step} />
          </Turn>
        )}
      </div>
    </div>
  );
}
