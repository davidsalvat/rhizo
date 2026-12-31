// What the page knows, and what it does with the server. The components show
// it and call it; they keep nothing of a conversation themselves.

import {
  type Affected,
  type Event,
  type Level,
  type Models,
  type More,
  Outside,
  Refused,
  type Said,
  type Server,
  type Sheet,
  type Task,
} from "./server.ts";
import { message, type Note, sameLine, written } from "./notes.ts";
import { suggested, Talk } from "./talk.ts";

/** How the page stands with its server. */
export type Link = "waiting" | "inside" | "lost" | "outside";

export type Mode = "comfortable" | "compact";

/** A message drawn before the server has said that it has it. */
export type Mine = {
  key: number;
  text: string;
  level: Level;
  n?: number;
  failed?: string;
  /** The server has told of one like it, and not answered yet: that one shows. */
  told?: boolean;
};

/** What is kept of a task here. */
type Open = {
  talk: Talk;
  asked: "no" | "now" | "yes";
  /** What was heard since it was asked for. */
  meanwhile: Change[];
  mine: Mine[];
  draft: string;
  /** The suggestion that was put away. */
  away?: string;
  /** The ideas being written, in the place of the draft. */
  ideas?: string[];
  /** Its files are shown, in the place of what was said. */
  files?: boolean;
  /** Notes on lines of them, not sent yet. */
  notes: Note[];
  /** The line to show and focus once it is here, 0 for where it ends. */
  at?: number;
};

/** What waits for the user in a task. */
export type Need = {
  task: Task;
  kind: "outside" | "unstarted" | "ended" | "answer";
  /** The line it is about, 0 for where the conversation ends. */
  at: number;
  /** Since when, as this computer has the time. */
  since: number;
};

/** What comes first of what waits (design D1 of `add-web-needs-you`). */
const ORDER: Need["kind"][] = ["outside", "unstarted", "ended", "answer"];

/** What happens in a conversation. */
type Change = { said: Said } | { more: More };

/** The task that is not one yet: an empty box. */
export const NEW = 0;

export const BLANK: Sheet = {
  name: "",
  purpose: "",
  program: "",
  image: "",
  args: [],
  memory: "",
  cpus: "",
  "cpu-time": "",
  ends: "",
  unused: "",
  network: "",
  files: [],
  skills: [],
};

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
  /** Whether others come in from a local network. */
  shared = false;
  /** The name this browser came in with. */
  name: string;
  current = NEW;
  mode: Mode;
  /** How much of an answer this reader wants. */
  level: Level;
  /** When the list was last told, for the time a task has worked. */
  private since = new Map<number, number>();
  /** When each task was last told of. */
  private told = new Map<number, number>();
  private opens = new Map<number, Open>();
  /** The last answer of each task that was shown in this browser. */
  private seen: Record<number, number>;
  private keys = 0;
  /** How many times something was sent. */
  sent = 0;
  /** Tasks that begin. The server has given them no number yet: here theirs
   * are below `NEW`. */
  private begins = new Map<number, Task>();
  /** Whether a narrow page shows its tasks, in the place of one of them. */
  list = false;
  /** What the page shows. */
  view: "task" | "cell" | "groups" | "people" = "task";
  /** The form of a new cell. */
  maker = { sheet: BLANK, group: "" };
  /** What models there are, once this browser asked and may choose. */
  models?: Models;
  /** The model chosen for new tasks, if not that of the arguments. */
  model?: string;
  private version = 0;
  private listeners = new Set<() => void>();
  private soon?: Timer;
  private over = new AbortController();
  /** Ends the wait of a page that was hidden, or its stream when it is. */
  private wake = () => {};

  constructor(
    readonly server: Server,
    private kept: Kept,
    private visible: () => boolean = () => true,
  ) {
    this.mode = kept.getItem("mode") === "compact" ? "compact" : "comfortable";
    this.model = kept.getItem("model") || undefined;
    const level = kept.getItem("level");
    this.level = level === "quick" || level === "detailed" ? level : "normal";
    this.name = kept.getItem("name") ?? "";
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
      open = { talk: new Talk(), asked: "no", meanwhile: [], mine: [], draft: "", notes: [] };
      this.opens.set(id, open);
    }
    return open;
  }

  /** Nothing was seen of the tasks there are. */
  private entered() {
    this.seen = {};
    this.kept.setItem("seen", "{}");
  }

  /** Comes in from a local network as `name`: why not, if so. */
  async enter(name: string, password: string): Promise<string | undefined> {
    try {
      await this.server.enter(password, name);
    } catch (e) {
      if (e instanceof Outside) return "That is not the password.";
      return e instanceof Refused ? e.message : "The server does not answer.";
    }
    this.name = name;
    this.kept.setItem("name", name);
    this.entered();
    void this.run("");
  }

  /** Who wrote a message, by the name it came with. */
  who(by?: string): string {
    if (!this.server.guest) return by ?? "You";
    return by === this.name ? "You" : (by ?? "Owner");
  }

  /** Hears the server until `end`, entering with the `secret` of a link
   * first if there is one. */
  async run(secret: string): Promise<void> {
    // A link is of the server's computer: on a network it is a wrong password.
    let left = this.server.guest ? "" : secret;
    while (!this.over.signal.aborted) {
      const stream = new AbortController();
      try {
        if (left) {
          await this.server.enter(left);
          this.entered();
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
      this.shared = event.shared ?? false;
      for (const task of event.tasks) this.hold(task, now);
      const there = new Set(event.tasks.map((t) => t.id));
      for (const id of this.opens.keys()) if (id > NEW && !there.has(id)) this.gone(id);
      // Something may have been said in between.
      for (const open of this.opens.values()) Object.assign(open, { asked: "no", meanwhile: [] });
      if (this.current === NEW && !this.fresh) this.current = this.rows()[0]?.id ?? NEW;
      void this.ask(this.current);
    } else if ("task" in event) {
      const { task } = event;
      this.hold(task, now);
      const others = this.tasks.filter((t) => t.id !== task.id);
      this.tasks = [...others, task].toSorted((a, b) => a.id - b.id);
    } else if ("gone" in event) {
      this.gone(event.gone);
    } else {
      this.hear("said" in event ? event.said.task : event.more.task, event);
    }
    this.look();
    this.heard();
  }

  /** `task` was told of at `now`. */
  private hold(task: Task, now: number) {
    this.since.set(task.id, now - (task.busy_ms ?? 0));
    this.told.set(task.id, now);
  }

  /** Task `id` was deleted, here or in another page. */
  private gone(id: number) {
    this.tasks = this.tasks.filter((t) => t.id !== id);
    this.opens.delete(id);
    this.since.delete(id);
    this.told.delete(id);
    if (this.current !== id) return;
    this.current = this.fresh ? NEW : (this.rows()[0]?.id ?? NEW);
    void this.ask(this.current);
  }

  private hear(task: number, change: Change) {
    const open = this.open(task);
    // The server keeps it until it is asked for.
    if (open.asked === "no") return;
    if (open.asked === "now") open.meanwhile.push(change);
    if ("said" in change) {
      const { kind, text } = change.said;
      const like = (m: Mine) => !m.told && !m.n && !m.failed && m.text === text;
      const mine = kind === "waiting" ? open.mine.find(like) : undefined;
      if (mine) mine.told = true;
      open.talk.add(change.said);
    } else open.talk.grow(change.more);
    open.mine = open.mine.filter((m) => m.n === undefined || !open.talk.has(m.n));
  }

  /** Asks for the conversation of task `id`, unless it is here. */
  async ask(id: number): Promise<void> {
    const open = this.open(id);
    if (id <= NEW || open.asked !== "no") return;
    open.asked = "now";
    const meanwhile: Change[] = [];
    open.meanwhile = meanwhile;
    await this.server.task(id).then(
      (said) => {
        // It was asked for again: this may have a gap before what came since.
        if (open.meanwhile !== meanwhile) return;
        open.asked = "yes";
        open.meanwhile = [];
        open.talk = new Talk();
        for (const line of said) this.hear(id, { said: line });
        for (const change of meanwhile) this.hear(id, change);
        this.changed();
      },
      () => {
        if (open.meanwhile === meanwhile) open.asked = "no";
        const shown = () => [id, this.task(id)?.explains?.task].includes(this.current);
        setTimeout(() => shown() && void this.ask(id), RETRY);
      },
    );
  }

  setMaker(change: Partial<Store["maker"]>) {
    this.maker = { ...this.maker, ...change };
    this.changed();
  }

  show(view: Store["view"]) {
    this.view = view;
    this.setList(false);
  }

  /** Asks what models there are, for who may choose one. */
  async askModels(): Promise<void> {
    if (this.server.guest) return;
    const models = await this.server.models().catch(() => undefined);
    if (!models) return;
    this.models = models;
    // The one chosen before is not there any more.
    const there = models.models.some((m) => m.name === this.model && !m.hosted);
    if (this.model && models.kind !== "none" && !there) this.setModel(undefined);
    this.changed();
  }

  /** The model of new tasks from now on, `undefined` for that of the
   * arguments. */
  setModel(model?: string) {
    this.model = model;
    this.kept.setItem("model", model ?? "");
    this.changed();
  }

  /** Has `model` answer in task `id` from now on: why not, if so. */
  async change(id: number, model: string): Promise<string | undefined> {
    return this.server.change(id, model).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Has the model server unload `model`: whom it affects, if that is to be
   * confirmed with its number, or why not. */
  async unload(model: string, confirm?: string): Promise<Affected | string | undefined> {
    try {
      const { confirm: number, tasks } = await this.server.unload(model, confirm);
      if (number && tasks) return { confirm: number, tasks };
    } catch (e) {
      return why(e);
    } finally {
      await this.askModels();
    }
  }

  /** Has an agent propose the cell for `text`, and goes to it. */
  async design(text: string, group: string): Promise<void> {
    this.go(await this.server.design(text, group));
  }

  /** Makes the cell whose card has `code`, and goes to it. */
  async make(sheet: Sheet, group: string, code: string): Promise<void> {
    const task = await this.server.make(sheet, group, code);
    this.maker = { sheet: BLANK, group };
    this.go(task);
  }

  go(id: number) {
    this.current = id;
    this.view = "task";
    void this.ask(id);
    this.setList(false);
  }

  setList(list: boolean) {
    this.list = list;
    this.look();
    this.changed();
  }

  setMode(mode: Mode) {
    this.mode = mode;
    this.kept.setItem("mode", mode);
    this.changed();
  }

  setLevel(level: Level) {
    this.level = level;
    this.kept.setItem("level", level);
    this.changed();
  }

  task(id: number): Task | undefined {
    return this.begins.get(id) ?? this.tasks.find((t) => t.id === id);
  }

  /** The ideas of task `id`: those being tried, or those set aside. */
  ideas(id: number, aside: boolean): Task[] {
    return this.tasks.filter((t) => t.of === id && t.aside === aside);
  }

  /** What was explained of task `id`. */
  explained(id: number): Task[] {
    return this.tasks.filter((t) => t.explains?.task === id);
  }

  /** The tasks as the list has them: copies of one stay in its place, ideas
   * being tried under theirs, and none that was set aside or explains. */
  rows(): Task[] {
    return this.tasks
      .filter((t) => !t.of && !t.explains)
      .toSorted((a, b) => (a.family ?? a.id) - (b.family ?? b.id) || a.id - b.id)
      .flatMap((t) => [t, ...this.ideas(t.id, false)]);
  }

  /** The other tasks that have the model of `task`, as copies do. */
  copies(task: Task): Task[] {
    const family = (t: Task) => t.family ?? t.id;
    return this.tasks.filter(
      (t) => t.id !== task.id && family(t) === family(task) && t.state !== "ended",
    );
  }

  /** How long task `id` has worked, in milliseconds. */
  busy(id: number): number {
    return Date.now() - (this.since.get(id) ?? Date.now());
  }

  /** Whether task `task` has an answer that was not shown here. */
  news(task: Task): boolean {
    return task.answer > (this.seen[task.id] ?? 0);
  }

  /** What waits for the user, one for each task at most: in the order of its
   * kinds, and of each the longest wait first. */
  needs(): Need[] {
    const all = this.rows().flatMap((task): Need[] => {
      const need = (kind: Need["kind"], at: number, ms = 0) => [
        { task, kind, at, since: (this.told.get(task.id) ?? Date.now()) - ms },
      ];
      if (task.card) return need("outside", task.card.n, task.card.ms);
      if (task.state === "unstarted") return need("unstarted", 0, task.since_ms);
      if ((task.end ?? 0) > (this.seen[task.id] ?? 0)) return need("ended", 0, task.since_ms);
      return this.news(task) ? need("answer", task.answer, task.answered_ms) : [];
    });
    const order = (need: Need) => ORDER.indexOf(need.kind);
    return all.toSorted((a, b) => order(a) - order(b) || a.since - b.since);
  }

  /** Goes to what `need` is about. */
  deal({ task, at }: Need) {
    Object.assign(this.open(task.id), { files: false, at });
    this.go(task.id);
  }

  /** Whether what is new of a task corrects what it said before. */
  corrects(task: Task): boolean {
    return this.news(task) && (task.corrected ?? 0) > (this.seen[task.id] ?? 0);
  }

  /** What the open task has to say is seen, if the page is. */
  private look() {
    const task = this.task(this.current);
    if (!task || this.list || !this.visible()) return;
    const last = Math.max(task.answer, task.end ?? 0);
    if (last <= (this.seen[task.id] ?? 0)) return;
    this.seen[task.id] = last;
    this.kept.setItem("seen", JSON.stringify(this.seen));
    this.changed();
  }

  write(id: number, draft: string) {
    this.open(id).draft = draft;
    this.changed();
  }

  /** What the box of `task` suggests, while it is empty. */
  suggests(task: Task): string | undefined {
    const open = this.open(task.id);
    if (open.draft || open.mine.length || task.state !== "idle") return undefined;
    const reply = suggested(open.talk.lines());
    return reply === open.away ? undefined : reply;
  }

  putAway(id: number, reply: string) {
    this.open(id).away = reply;
    this.changed();
  }

  /** Sends what is written in the open task. */
  send() {
    const open = this.open(this.current);
    const text = open.draft.trim();
    if (!text) return;
    this.sent++;
    open.draft = "";
    open.files = false;
    void this.say(this.current, text);
  }

  /** Tries again to start the agent of task `id`: why it cannot be asked,
   * if so. */
  async startAgain(id: number): Promise<string | undefined> {
    return this.server.startAgain(id).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Stops the answer in task `id`, whose message comes back to the box: why
   * not, if so. */
  async stop(id: number): Promise<string | undefined> {
    try {
      const text = await this.server.stop(id);
      this.write(id, [text, this.open(id).draft].filter(Boolean).join("\n"));
    } catch (e) {
      return why(e);
    }
  }

  setFiles(id: number, files: boolean) {
    this.open(id).files = files;
    this.changed();
  }

  /** Writes `note` in task `id`, in the place of the one on its line. */
  note(id: number, note: Note) {
    const open = this.open(id);
    const there = open.notes.some((n) => sameLine(n, note));
    open.notes = there
      ? open.notes.map((n) => (sameLine(n, note) ? note : n))
      : [...open.notes, note];
    this.changed();
  }

  forget(id: number, note: Note) {
    const open = this.open(id);
    open.notes = open.notes.filter((n) => !sameLine(n, note));
    this.changed();
  }

  /** Sends the notes of task `id` as one message, and shows the conversation. */
  sendNotes(id: number) {
    const open = this.open(id);
    if (!written(open.notes).length) return;
    const text = message(open.notes);
    this.sent++;
    open.notes = [];
    open.files = false;
    void this.say(id, text);
  }

  setIdeas(id: number, ideas?: string[]) {
    this.open(id).ideas = ideas;
    this.changed();
  }

  /** Tries what is written as ideas in copies of task `id`, and goes to the
   * first: why not, if so. */
  async tryIdeas(id: number): Promise<string | undefined> {
    const open = this.open(id);
    const texts = (open.ideas ?? []).filter((t) => t.trim());
    try {
      const [first] = await this.server.ideas(id, texts, this.level);
      open.ideas = undefined;
      // The first of them was the draft.
      open.draft = "";
      if (this.current === id && first) this.go(first);
    } catch (e) {
      return why(e);
    }
  }

  /** Explains what line `n` of task `id` offers: why not, if so. */
  async explain(id: number, n: number): Promise<string | undefined> {
    return this.server.explain(id, n).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Has what task `id` explains go with the next message, or not: why not,
   * if so. */
  async pin(id: number, on: boolean): Promise<string | undefined> {
    return this.server.pin(id, on).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Goes on with idea `id`: why not, if so. */
  async use(id: number): Promise<string | undefined> {
    return this.server.use(id).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Makes idea `id` a task again: why not, if so. */
  async bringBack(id: number): Promise<string | undefined> {
    return this.server.bringBack(id).then(
      () => undefined,
      (e) => why(e),
    );
  }

  /** Deletes task `id`: why it is still there, if it is. */
  async delete(id: number): Promise<string | undefined> {
    try {
      await this.server.delete(id);
    } catch (e) {
      return why(e);
    }
    this.gone(id);
    this.changed();
  }

  /** Begins a task with `text`, and shows it while the server starts it. */
  private async begin(text: string, again?: Mine) {
    const box = this.open(NEW);
    const id = Math.min(NEW, ...this.begins.keys()) - 1;
    const name = text.split("\n")[0]!;
    this.begins.set(id, {
      id,
      name,
      state: "working",
      busy_ms: 0,
      answer: 0,
      cut: false,
      bare: false,
    });
    this.since.set(id, Date.now());
    const level = again?.level ?? this.level;
    const first: Mine = { key: again?.key ?? ++this.keys, text, level };
    const open = this.open(id);
    Object.assign(open, { mine: [first], draft: box.draft });
    box.mine = box.mine.filter((m) => m !== again);
    box.draft = "";
    this.current = id;
    this.changed();
    const over = (to: number, lines: string[]) => {
      const { draft } = this.open(to);
      this.open(to).draft = [...lines, open.draft, draft].filter(Boolean).join("\n");
      this.begins.delete(id);
      this.opens.delete(id);
      if (this.current === id) this.current = to;
    };
    try {
      const task = await this.server.start(text, level, this.model);
      // Its first message is in what the server has of it.
      await this.ask(task);
      const later = open.mine.slice(1);
      this.open(task).mine.push(...later);
      over(task, []);
      this.look();
      this.changed();
      // One by one, as they were sent; whether each arrived shows in the task.
      for (const mine of later) await this.say(task, mine.text, mine);
    } catch (e) {
      box.mine.push({ ...first, failed: why(e) });
      over(
        NEW,
        open.mine.slice(1).map((m) => m.text),
      );
      this.changed();
    }
  }

  /** Sends `text`, or `again` what did not arrive. */
  async say(id: number, text: string, again?: Mine, level = this.level): Promise<void> {
    if (id === NEW) return this.begin(text, again);
    const open = this.open(id);
    const mine: Mine = {
      key: again?.key ?? ++this.keys,
      text,
      level: again?.level ?? level,
    };
    const change = (old: Mine | undefined, now: Mine[]) => {
      open.mine = open.mine.flatMap((m) => (m === old ? now : [m]));
      this.changed();
    };
    if (!again) open.mine = [...open.mine, mine];
    change(again, [mine]);
    // It is sent when its task has begun.
    if (id < NEW) return;
    try {
      const n = await this.server.say(id, text, mine.level);
      change(mine, open.talk.has(n) ? [] : [{ ...mine, n, told: false }]);
    } catch (e) {
      change(mine, [{ ...mine, failed: why(e), told: false }]);
    }
  }
}

/** Why what was asked was not done. */
function why(e: unknown): string {
  return e instanceof Refused ? e.message : "it may not have arrived";
}
