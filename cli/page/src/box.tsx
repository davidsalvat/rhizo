import { useEffect, useRef, useState } from "react";
import { Branches, canTry, Ideas } from "./ideas.tsx";
import { type Mine, NEW, type Store } from "./store.ts";
import { Choose } from "./models.tsx";
import type { Level, Task } from "./server.ts";

export function focusBox() {
  // After what was asked for with it is drawn.
  setTimeout(() => document.getElementById("message")?.focus());
}

/** Messages of a new task that did not arrive: there is no task to show
 * them in. */
function Lost({ store, mine }: { store: Store; mine: Mine }) {
  return (
    <div className="mb-3 rounded-lg bg-hover px-3.5 py-2">
      <p className="wrap-anywhere whitespace-pre-wrap">{mine.text}</p>
      <Unsent why={mine.failed} again={() => store.say(NEW, mine.text, mine)} />
    </div>
  );
}

/** Says that a message was not sent, with a way to send it. */
export function Unsent({ why, again }: { why?: string; again?: () => void }) {
  if (why === undefined) return null;
  return (
    <p className="text-sm text-danger">
      Not sent: {why}.{" "}
      {again && (
        <button className="cursor-pointer underline" onClick={again}>
          Send again
        </button>
      )}
    </p>
  );
}

/** Stops the answer of a task. */
function Stop({ store, task }: { store: Store; task: Task }) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string>();
  return (
    <>
      {failed && (
        <span className="self-center text-sm text-danger" role="alert">
          Not stopped: {failed}.
        </span>
      )}
      <button
        type="button"
        className="grid size-9 cursor-pointer place-items-center rounded-lg hover:bg-hover compact:size-7.5 compact:rounded-md"
        aria-label="Stop"
        title="Stop this answer"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          setFailed(await store.stop(task.id));
          setBusy(false);
          focusBox();
        }}
      >
        <svg className="size-4" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
          <rect x="3" y="3" width="10" height="10" rx="2" />
        </svg>
      </button>
    </>
  );
}

export function Box({ store, task }: { store: Store; task?: Task }) {
  const open = store.open(store.current);
  const text = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (store.current === NEW) text.current?.focus();
  }, [store]);
  if (task?.state === "ended" || task?.aside) return null;
  const reply = task && store.suggests(task);
  const take = () => {
    if (task && reply) store.write(task.id, reply);
    text.current?.focus();
  };
  const at = "mx-auto mb-4 w-full max-w-3xl px-4 compact:mb-2 compact:max-w-[52rem]";
  if (task && open.ideas)
    return (
      <div className={at}>
        <Ideas key={task.id} store={store} task={task} />
      </div>
    );
  return (
    <div className={at}>
      {!task && open.mine.map((mine) => <Lost key={mine.key} store={store} mine={mine} />)}
      {!task && <Choose store={store} />}
      <form
        className="flex items-end justify-end gap-1.5 rounded-xl border border-line p-1.5 focus-within:border-edge max-md:flex-wrap compact:rounded-lg compact:p-1"
        onSubmit={(e) => {
          e.preventDefault();
          store.send();
          text.current?.focus();
        }}
      >
        <textarea
          ref={text}
          id="message"
          className="field-sizing-content max-h-40 min-h-9 flex-1 resize-none max-md:basis-full px-2.5 py-1.5 outline-none placeholder:text-muted max-md:text-base compact:min-h-7.5 compact:px-2 compact:py-1"
          rows={1}
          enterKeyHint="send"
          aria-label="Message"
          placeholder={reply ?? "Message"}
          aria-describedby={reply && "suggests"}
          value={open.draft}
          onChange={(e) => store.write(store.current, e.target.value)}
          onKeyDown={(e) => {
            if (task && reply && !e.shiftKey && !e.nativeEvent.isComposing) {
              if (e.key === "Tab") {
                e.preventDefault();
                return take();
              }
              if (e.key === "Escape") return store.putAway(task.id, reply);
            }
            if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
            e.preventDefault();
            store.send();
          }}
        />
        {reply && (
          <button
            type="button"
            tabIndex={-1}
            className="h-9 cursor-pointer rounded-lg px-2 text-xs text-muted hover:bg-hover hover:text-text compact:h-7.5 compact:rounded-md"
            aria-label="Write the suggested reply"
            title="Write the suggested reply"
            onClick={take}
          >
            <span className="max-md:hidden">Tab</span>
            <span className="md:hidden">Use</span>
          </button>
        )}
        {reply && (
          <span id="suggests" className="sr-only">
            Suggested: {reply}. Tab writes it, Escape puts it away.
          </span>
        )}
        {canTry(store, task) && (
          <button
            type="button"
            className="grid size-9 cursor-pointer place-items-center rounded-lg text-muted hover:bg-hover hover:text-text compact:size-7.5 compact:rounded-md"
            aria-label="Try several ideas"
            title="Try several ideas at once"
            onClick={() => store.setIdeas(task.id, [open.draft, ""])}
          >
            <Branches />
          </button>
        )}
        {task?.stop && <Stop key={task.id} store={store} task={task} />}
        <select
          className="h-9 cursor-pointer rounded-lg px-1 text-sm text-muted outline-none hover:bg-hover hover:text-text compact:h-7.5 compact:rounded-md"
          aria-label="Length of answers"
          title="How much of an answer you want"
          value={store.level}
          onChange={(e) => store.setLevel(e.target.value as Level)}
        >
          <option value="quick">Quick</option>
          <option value="normal">Normal</option>
          <option value="detailed">Detailed</option>
        </select>
        <button
          className="grid size-9 cursor-pointer place-items-center rounded-lg bg-accent text-on-accent compact:size-7.5 compact:rounded-md"
          aria-label="Send"
        >
          <svg
            className="size-4"
            viewBox="0 0 16 16"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.8"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
          >
            <path d="M8 13V3M3.5 7.5 8 3l4.5 4.5" />
          </svg>
        </button>
      </form>
    </div>
  );
}
