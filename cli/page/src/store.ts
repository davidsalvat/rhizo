// What the page knows, and what it does with the server. The components show
// it and call it; they keep nothing of a conversation themselves.

import { type Event, Outside, Refused, type Said, type Server, type Task } from "./server.ts";
import { Talk } from "./talk.ts";

/** How the page stands with its server. */
export type Link = "waiting" | "inside" | "lost" | "outside";

export type Mode = "comfortable" | "compact";

/** A message drawn before the server has said that it has it. */
export type Mine = { key: number; text: string; n?: number; failed?: string };

/** What is kept of a task here. */
type Open = { talk: Talk; asked: "no" | "now" | "yes"; mine: Mine[]; draft: string };

/** The task that is not one yet: an empty box. */
export const NEW = 0;

/** How often a page nobody sees looks whether there is an answer. A browser
 * opens 6 connections to a server, for all its pages: only those that are
 * seen keep one. */
const LOOK = 15_000;
const RETRY = 1_000;

/** Lines that come within this time, in milliseconds, are drawn together. */
const SOON = 50;

type Kept = Pick<Storage, "getItem" | "setItem">;

export class Store {
  link: Link = "waiting";
  tasks: Task[] = [];
  /** Whether new tasks can be started. */
  fresh = false;
  current = NEW;
  mode: Mode;
  /** When the list was last told, for the time a task has worked. */
  private since = new Map<number, number>();
  private opens = new Map<number, Open>();
  /** The last answer of each task that was shown in this browser. */
  private seen: Record<number, number>;
  private keys = 0;
  /** What was sent to the new task that is shown, while it begins. */
  private later?: string[];
  private version = 0;
  private listeners = new Set<() => void>();
  private soon?: Timer;
  private over = new AbortController();
  /** Ends the wait of a page that was hidden, or its stream when it is. */
  private wake = () => {};

  constructor(
    private server: Server,
    private kept: Kept,
    private visible: () => boolean = () => true,
  ) {
    this.mode = kept.getItem("mode") === "compact" ? "compact" : "comfortable";
    this.seen = JSON.parse(kept.getItem("seen") ?? "{}") as Record<number, number>;
  }

  // For `useSyncExternalStore`.
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };
  snapshot = () => this.version;

  private changed() {
    clearTimeout(this.soon);
    this.soon = undefined;
    this.version++;
    for (const listener of this.listeners) listener();
  }

  /** `changed`, once for all the lines that come together. */
  private heard() {
    this.soon ??= setTimeout(() => this.changed(), SOON);
  }

  open(id: number): Open {
    let open = this.opens.get(id);
    if (!open) {
      open = { talk: new Talk(), asked: "no", mine: [], draft: "" };
      this.opens.set(id, open);
    }
    return open;
  }

  /** Hears the server until `end`, entering with the `secret` of a link
   * first if there is one. */
  async run(secret: string): Promise<void> {
    let left = secret;
    while (!this.over.signal.aborted) {
      const stream = new AbortController();
      try {
        if (left) {
          await this.server.enter(left);
          this.seen = {};
          this.kept.setItem("seen", "{}");
        }
        left = "";
        this.wake = () => this.visible() || stream.abort();
        for await (const event of this.server.events(
          AbortSignal.any([stream.signal, this.over.signal]),
        )) {
          this.take(event);
          if (!this.visible()) break;
        }
        if (this.visible()) this.stands("lost");
      } catch (e) {
        if (e instanceof Outside) return this.stands("outside");
        if (!stream.signal.aborted && !this.over.signal.aborted) this.stands("lost");
      }
      stream.abort();
      await new Promise<void>((next) => {
        const timer = setTimeout(next, this.visible() ? RETRY : LOOK);
        this.wake = () => {
          if (!this.visible()) return;
          clearTimeout(timer);
          next();
        };
      });
    }
  }

  end() {
    this.over.abort();
  }

  /** The page was shown or hidden. */
  shown() {
    this.look();
    this.wake();
  }

  private stands(link: Link) {
    this.link = link;
    this.changed();
  }

  private take(event: Event) {
    this.link = "inside";
    const now = Date.now();
    if ("tasks" in event) {
      this.tasks = event.tasks;
      this.fresh = event.fresh;
      for (const task of event.tasks) this.since.set(task.id, now - (task.busy_ms ?? 0));
      // Something may have been said in between.
      for (const open of this.opens.values()) open.asked = "no";
      if (this.current === NEW && !this.fresh) this.current = event.tasks[0]?.id ?? NEW;
      this.ask(this.current);
    } else if ("task" in event) {
      const { task } = event;
      this.since.set(task.id, now - (task.busy_ms ?? 0));
      const others = this.tasks.filter((t) => t.id !== task.id);
      this.tasks = [...others, task].toSorted((a, b) => a.id - b.id);
    } else {
      this.hear(event.said);
    }
    this.look();
    this.heard();
  }

  private hear(line: Said) {
    const open = this.open(line.task);
    // The server keeps it until it is asked for.
    if (open.asked === "no") return;
    open.talk.add(line);
    open.mine = open.mine.filter((m) => m.n === undefined || !open.talk.has(m.n));
  }

  /** Asks for the conversation of task `id`, unless it is here. */
  ask(id: number): void {
    const open = this.open(id);
    if (id === NEW || open.asked !== "no") return;
    open.asked = "now";
    void this.server.task(id).then(
      (said) => {
        // What came meanwhile goes on from it; what is older may have a gap.
        const since = open.talk.lines().filter((l) => l.n > (said.at(-1)?.n ?? 0));
        open.talk = new Talk();
        for (const line of [...said, ...since]) this.hear(line);
        if (open.asked === "now") open.asked = "yes";
        this.changed();
      },
      () => {
        if (open.asked === "now") open.asked = "no";
        setTimeout(() => this.current === id && this.ask(id), RETRY);
      },
    );
  }

  go(id: number) {
    this.current = id;
    this.later = undefined;
    this.ask(id);
    this.look();
    this.changed();
  }

  setMode(mode: Mode) {
    this.mode = mode;
    this.kept.setItem("mode", mode);
    this.changed();
  }

  task(id: number): Task | undefined {
    return this.tasks.find((t) => t.id === id);
  }

  /** How long task `id` has worked, in milliseconds. */
  busy(id: number): number {
    return Date.now() - (this.since.get(id) ?? Date.now());
  }

  /** Whether task `task` has an answer that was not shown here. */
  news(task: Task): boolean {
    return task.answer > (this.seen[task.id] ?? 0);
  }

  /** What the open task has to say is seen, if the page is. */
  private look() {
    const task = this.task(this.current);
    if (!task || !this.visible() || !this.news(task)) return;
    this.seen[task.id] = task.answer;
    this.kept.setItem("seen", JSON.stringify(this.seen));
    this.changed();
  }

  write(id: number, draft: string) {
    this.open(id).draft = draft;
    this.changed();
  }

  /** Sends what is written in the open task. */
  send() {
    const open = this.open(this.current);
    const text = open.draft.trim();
    if (!text) return;
    open.draft = "";
    if (!this.later) return void this.say(this.current, text);
    this.later.push(text);
    this.changed();
  }

  /** Begins a task with `text`, and shows it if nothing else was since. */
  private async begin(text: string) {
    const open = this.open(NEW);
    const later: string[] = [];
    this.later = later;
    try {
      const task = await this.server.start(text);
      if (this.later === later) {
        this.open(task).draft = open.draft;
        open.draft = "";
        this.go(task);
      }
      // One by one, as they were sent; whether each arrived shows in the task.
      void later.reduce((sent, text) => sent.then(() => this.say(task, text)), Promise.resolve());
    } catch (e) {
      open.draft = [...later, open.draft].filter(Boolean).join("\n");
      if (this.later === later) this.later = undefined;
      throw e;
    }
  }

  /** Sends `text`, or `again` what did not arrive. */
  say(id: number, text: string, again?: Mine): Promise<void> {
    const open = this.open(id);
    const mine: Mine = { key: again?.key ?? ++this.keys, text };
    open.mine = [...open.mine.filter((m) => m !== again), mine];
    this.changed();
    const sent =
      id === NEW
        ? this.begin(text).then(() => {
            open.mine = open.mine.filter((m) => m !== mine);
          })
        : this.server.say(id, text).then((n) => {
            open.mine = open.mine.flatMap((m) =>
              m !== mine ? [m] : open.talk.has(n) ? [] : [{ ...mine, n }],
            );
          });
    return sent.then(
      () => this.changed(),
      (e: unknown) => {
        const failed = e instanceof Refused ? e.message : "it may not have arrived";
        open.mine = open.mine.map((m) => (m === mine ? { ...mine, failed } : m));
        this.changed();
      },
    );
  }
}
