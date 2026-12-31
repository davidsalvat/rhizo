// A pretend `rhizo web`, to work on the page with no VM, no model and no
// Rust: `bun run dev [RECORDING]`. It plays a recording of what the real one
// sends, and answers each message with the same words. No part of it is in
// `rhizo`.

import page from "../index.html";
import type {
  Both,
  Card,
  Event,
  File,
  Files,
  Group,
  Model,
  Models,
  Rules,
  RulesCard,
  Said,
  Session,
  Sheet,
  Task,
} from "../src/server.ts";
import { BLANK } from "../src/store.ts";

/** A line of a recording: an event, and how long after the one before. */
type Step = { after: number; event: Event };

export async function recording(name: string): Promise<Step[]> {
  const text = await Bun.file(`${import.meta.dir}/recordings/${name}.jsonl`).text();
  return text
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as Step);
}

type Asked = {
  do: string;
  task?: number;
  text: string;
  texts?: string[];
  model?: string;
  confirm?: string;
  sheet: Sheet;
  group: string;
  code: string;
  n?: number;
  words?: string;
  place?: string;
  on?: boolean;
  answer?: string;
  rules?: Rules;
  name?: string;
  id?: string;
  /** Who asks, which the real server knows by the session. */
  by?: string;
};

/** What Ollama may tell of a model, but for what `more` says. */
export function model(name: string, more?: Partial<Model>): Model {
  const [parameters, quantization] = ["20.9B", "MXFP4"];
  const known = { size: 13.8e9, parameters, quantization, tools: true, fits: "yes" } as const;
  return { name, hosted: false, loaded: null, ...known, ...more };
}

/** A file with nothing to say of it, but for what `more` does. */
export function file(path: string, more?: Partial<File>): File {
  return { path, at: path, kind: "file", size: 0, change: null, ...more };
}

const SERVER = "http://127.0.0.1:11434";
/** A certificate of the tests, which no browser trusts. */
const PEM = (name: string) => Bun.file(`${import.meta.dir}/../../testdata/proxy/${name}`);

export class Pretend {
  readonly token = "pretend";
  private secret = "pretend";
  private tasks = new Map<number, Task>();
  private said: Said[] = [];
  private listeners = new Set<(event: Event) => void>();
  private n = 0;
  private kept: Sheet[] = [];
  private groups: Group[] = [
    { name: "team", code: "c0de", rows: [["all", "256 MiB"]], cells: null, most: 4 },
  ];
  /** The last turn of each task: a message waits for the one before. */
  private turns = new Map<number, Promise<void>>();
  /** How long an agent takes for each part of its answer, in milliseconds. */
  slow = 700;
  /** Whether requests for a conversation get no answer yet. */
  held?: Promise<void>;
  /** What a new task waits for, and fails with. */
  begins?: Promise<void>;
  /** Whether there is no room for an agent that did not start. */
  full = false;
  /** What models there are; `undefined` for a browser that may not ask. */
  models?: Models = {
    kind: "ollama",
    given: "gpt-oss:20b",
    cut: false,
    models: [model("gpt-oss:20b"), model("qwen3:8b", { size: 5.2e9, parameters: "8.2B" })],
  };
  /** Who is inside, once it is on a network. */
  sessions?: Session[];
  /** Whether so many passwords were wrong that none is looked at. */
  tired = false;
  /** Why no answer can be stopped, if so. */
  noStop?: string;
  /** How many answers of each task were stopped. */
  private stops = new Map<number, number>();
  /** What every task has as files, or why they are not read. */
  files: Files | string = {
    files: [
      file("/tmp", { kind: "directory", size: null }),
      file("/tmp/notes.md", { change: "changed", size: 34 }),
      file("/tmp/plan.md", { change: "added", size: 11 }),
      file("/tmp/ship.txt", { size: 7 }),
      file("/tmp/old.txt", { change: "removed", size: 5 }),
    ],
    more: false,
  };
  /** What is in them. */
  /** Pictures of its files, by their paths as the page asks for them. */
  readonly pictures: Record<string, Uint8Array<ArrayBuffer>> = {};
  readonly contents: Record<string, Both> = {
    "/tmp/notes.md": {
      is: { text: "# The ship\nIts name is Ada.\n" },
      was: { text: "# The ship\nIt has no name.\n" },
    },
    "/tmp/plan.md": { is: { text: "Set sail.\n" }, was: null },
    "/tmp/ship.txt": { is: { text: "a ship\n" }, was: { text: "a ship\n" } },
    "/tmp/old.txt": { is: { why: "no such file" }, was: { text: "gone\n" } },
  };
  /** Whether every request fails. */
  down = false;

  /** Something happens. */
  tell(event: Event) {
    if ("tasks" in event) this.tasks = new Map(event.tasks.map((t) => [t.id, t]));
    else if ("gone" in event) this.tasks.delete(event.gone);
    else if ("task" in event) this.tasks.set(event.task.id, event.task);
    else if ("more" in event) {
      const { n, at, text } = event.more;
      const grown = (s: Said) => ({ ...s, text: s.text.slice(0, at) + text });
      this.said = this.said.map((s) => (s.n === n ? grown(s) : s));
    } else {
      const { said } = event;
      this.n = Math.max(this.n, said.n);
      this.said = [...this.said.filter((s) => s.n !== said.was), said];
    }
    for (const listener of this.listeners) listener(event);
  }

  async play(steps: Step[]) {
    for (const { after, event } of steps) {
      if (after) await Bun.sleep(after);
      this.tell(event);
    }
  }

  private says(task: number, kind: Said["kind"], text: string, more?: Partial<Said>): number {
    this.tell({ said: { task, n: this.n + 1, kind, text, ...more } });
    return this.n;
  }

  private stands(id: number, change: Partial<Task>) {
    const none: Task = {
      id,
      name: "",
      state: "idle",
      busy_ms: null,
      answer: 0,
      cut: false,
      bare: false,
    };
    this.tell({ task: { ...none, ...this.tasks.get(id), ...change } });
  }

  task(id: number): Task {
    return this.tasks.get(id)!;
  }

  suspend(task: number): void {
    this.stands(task, { state: "suspended" });
  }

  private async answer(task: number, text: string, was: number, by?: string) {
    const stops = this.stops.get(task);
    const stopped = () => this.stops.get(task) !== stops;
    this.says(task, "you", text, { was, by });
    for (const { id, explains: of } of this.tasks.values())
      if (of?.task === task && of.pinned) this.stands(id, { explains: { ...of, given: true } });
    const { noStop } = this;
    this.stands(task, { state: "working", busy_ms: 0, stop: !noStop, no_stop: noStop });
    await Bun.sleep(this.slow);
    if (stopped()) return;
    const [first, ...words] = "This is a pretend answer: there is no agent.".split(/(?= )/);
    let at = first!.length;
    const n = this.says(task, "text", first!);
    for (const word of words) {
      await Bun.sleep(this.slow / 20);
      if (stopped()) return;
      this.tell({ more: { task, n, at, text: word } });
      at += word.length;
    }
    await Bun.sleep(this.slow);
    if (stopped()) return;
    const [agent_ns, model_ns] = [2.02e9, 2e9];
    const answer = this.says(task, "turn", "", { total_ns: 2.05e9, model_ns, agent_ns });
    this.stands(task, { state: "idle", busy_ms: null, answer, stop: false, no_stop: undefined });
  }

  private ofIdeas({ do: does, task: id = 0, texts = [] }: Asked): Response {
    const task = this.tasks.get(id)!;
    if (does === "ideas") {
      if (this.full) return Response.json({ why: "the VM has no memory" }, { status: 409 });
      const lines = this.said.filter((s) => s.task === id);
      const { bare, model, family = id } = task;
      const tasks = texts.map((text) => {
        const idea = Math.max(...this.tasks.keys()) + 1;
        this.said.push(...lines.map((s) => ({ ...s, task: idea })));
        this.stands(idea, { name: text, of: id, aside: false, family, bare, model });
        const n = this.says(idea, "waiting", text);
        this.turns.set(idea, this.answer(idea, text, n));
        return idea;
      });
      return Response.json({ tasks });
    }
    if (does === "use") {
      const { of } = task;
      const { name } = this.tasks.get(of!)!;
      this.stands(id, { name, of: undefined, aside: undefined });
      this.stands(of!, { name: `${name} (before the ideas)` });
      for (const t of this.tasks.values())
        if (t.id === of || t.of === of) this.stands(t.id, { of: id, aside: true });
    } else this.stands(id, { of: undefined, aside: undefined });
    return Response.json({});
  }

  private line(n: number): string {
    return this.said.find((s) => s.n === n)!.text;
  }

  private explains({ do: does, task: id = 0, n = 0, on = false, ...of }: Asked): Response {
    const task = this.tasks.get(id)!;
    if (does === "pin") {
      this.stands(id, { explains: { ...task.explains!, pinned: on } });
      return Response.json({});
    }
    if (this.full) return Response.json({ why: "the VM has no memory" }, { status: 409 });
    const copy = Math.max(...this.tasks.keys()) + 1;
    const name = of.text ? `${of.text} (${of.words})` : (of.words ?? this.line(n));
    const explains = { task: id, n, pinned: false, given: false, place: of.place };
    this.stands(copy, { name, explains, family: id, state: "working", busy_ms: 0 });
    const waits = this.says(
      copy,
      "waiting",
      `Of what you answered, explain this, in the language you answered in: ${name}`,
    );
    const ends = () => this.stands(copy, { state: "ended" });
    this.turns.set(copy, this.answer(copy, name, waits).then(ends));
    return Response.json({ task: copy });
  }

  private stop(task: number): Response {
    if (!this.tasks.get(task)?.stop)
      return Response.json({ why: "it is not answering" }, { status: 409 });
    this.stops.set(task, (this.stops.get(task) ?? 0) + 1);
    this.turns.delete(task);
    const { text } = this.said.findLast((s) => s.task === task && s.kind === "you")!;
    this.says(task, "stopped", "");
    this.stands(task, { state: "idle", busy_ms: null, stop: false });
    return Response.json({ text });
  }

  /** Its card: what the real server reads in a sheet is not here. */
  private card(asked: Asked): Card {
    const { sheet, group } = asked;
    const outside = group ? [{ what: "memory", asks: sheet.memory, allowed: "64 MiB" }] : [];
    const rows: Card["rows"] = [
      ["code", "c0de"],
      ...(sheet.model ? [["model", sheet.model.name] as [string, string]] : []),
      ["program", sheet.model ? "an agent to talk to" : sheet.program || sheet.image],
      ["memory", sheet.memory || "128 MiB"],
      ["network", sheet.network || "none"],
      ...sheet.files.map((f): [string, string] => ["  a copy of", f.from]),
      ["it says", sheet.purpose],
    ];
    const code = Bun.hash(JSON.stringify([sheet, group])).toString(16);
    return { name: sheet.name || "cell", code, rows, outside, asked: true };
  }

  private ofGroups(asked: Asked): Response {
    const { rules } = asked;
    if (rules?.memory === "lots")
      return Response.json({ why: "`memory` is a size such as 256M" }, { status: 409 });
    if (rules) {
      const code = Bun.hash(JSON.stringify(rules)).toString(16);
      const rows: RulesCard["rows"] = [
        ["code", code],
        ["all", rules.memory || "512 MiB"],
        ["programs", rules.programs.join("\n") || "none"],
        ["models", rules.models.join("\n") || "none"],
      ];
      const card = { name: rules.name, code, rows };
      if (asked.do === "rules") return Response.json(card);
      if (asked.code !== code) return Response.json({ why: "changed" }, { status: 409 });
      this.groups.push({ ...card, cells: 0, most: Number(rules.cells || 4) });
    }
    for (const group of this.groups) {
      if (group.name !== asked.group) continue;
      group.cells = asked.do === "start-group" ? 0 : null;
    }
    return Response.json({ groups: this.groups });
  }

  private make(asked: Asked): Response {
    if (asked.code !== this.card(asked).code)
      return Response.json({ why: "something in it changed" }, { status: 409 });
    const id = this.tasks.size + 1;
    const { model } = asked.sheet;
    if (model) {
      this.stands(id, { name: this.card(asked).name, model: model.name });
      return Response.json({ task: id });
    }
    this.stands(id, { name: this.card(asked).name, made: true });
    this.says(id, "text", "This is what a pretend cell prints.");
    return Response.json({ task: id });
  }

  private answered(asked: Asked): Response {
    if (asked.answer === "always" && !asked.code)
      return Response.json({ code: "c0de", rows: [["each", "64 MiB", "128 MiB"]] });
    const id = Math.max(0, ...this.tasks.keys()) + 1;
    const line = this.said.find((s) => s.n === asked.n)!;
    const yes = asked.answer !== "no";
    this.tell({ said: { ...line, answer: yes ? id : "no" } });
    if (yes) {
      this.stands(id, { name: line.text, made: true });
      this.says(id, "text", "This is what a pretend cell prints.");
    }
    return Response.json({});
  }

  /** The program of the last task passes its checks. */
  writes() {
    const id = Math.max(...this.tasks.keys());
    this.says(id, "writing", "try 2:");
    this.says(id, "writing", "ok check 1");
    this.says(id, "program", "console.log([2, 3, 5].join('\\n'));");
    this.stands(id, { writing: false });
    const files = [{ from: "/state/programs/ab12", at: "/main.js" }];
    const sheet = { ...BLANK, name: "primes", image: "oven/bun:1.5.0-distroless", files };
    this.says(id, "sheet", "primes", { sheet, why: null });
  }

  private command(asked: Asked): Response {
    if (asked.do === "sessions") return Response.json({ sessions: this.sessions });
    if (asked.do === "end-session") {
      this.sessions = this.sessions!.filter((s) => s.id !== asked.id);
      return Response.json({});
    }
    if (asked.do === "choices")
      return Response.json({
        images: ["oven/bun:1.5.0-distroless"],
        skills: [{ name: "csv", description: "Reads CSV files.", asks: "nothing" }],
        groups: this.groups.map((g) => g.name),
        kept: this.kept,
        models: (this.models?.models ?? []).map(({ name }) => ({ name, server: SERVER })),
      });
    if (asked.do === "sheet") {
      if (asked.sheet.memory === "lots")
        return Response.json({ why: "`memory` is a size such as 256M" }, { status: 409 });
      return Response.json(this.card(asked));
    }
    if (asked.do === "make") return this.make(asked);
    if (asked.do === "keep" || asked.do === "forget") {
      if (asked.do === "keep") this.kept.push(asked.sheet);
      else this.kept = this.kept.filter((k) => k.name !== asked.name);
      return Response.json({});
    }
    if (asked.do === "answer") return this.answered(asked);
    if (asked.do === "wake") {
      this.stands(asked.task!, { state: "idle" });
      return Response.json({});
    }
    if (asked.do === "stop") return this.stop(asked.task!);
    if (asked.do === "summary")
      return Response.json({
        rows: [
          ["cells made", "3"],
          ["cells ended", "1"],
          ["you answered", "1 once, 0 always, 1 no"],
          ["memory now", "48 MiB"],
          ["CPU time of those there", "2.140 s"],
        ],
      });
    if (/group|rules/.test(asked.do)) return this.ofGroups(asked);
    let id = asked.task ?? 0;
    if (["ideas", "use", "bring-back"].includes(asked.do)) return this.ofIdeas(asked);
    if (["explain", "pin"].includes(asked.do)) return this.explains(asked);
    if (asked.do === "delete") {
      this.tell({ gone: id });
      return Response.json({});
    }
    if (this.tasks.get(id)?.state === "unstarted" && !this.full) {
      this.stands(id, { state: "working", busy_ms: 0, why: undefined });
      const waits = this.said.filter((s) => s.task === id && s.kind === "waiting");
      const all = waits.reduce(
        (before, { text, n }) => before.then(() => this.answer(id, text, n)),
        Promise.resolve(),
      );
      this.turns.set(id, all);
    }
    if (asked.do === "start") return Response.json({});
    if (asked.do === "design") {
      id = Math.max(0, ...this.tasks.keys()) + 1;
      const { group } = asked;
      this.stands(id, { name: asked.text.split("\n")[0]!, designer: true, group });
      const purpose = "Prints the first hundred primes";
      const sheet = { ...BLANK, name: "primes", purpose, image: "oven/bun:1.5.0-distroless" };
      this.says(id, "you", asked.text);
      if (asked.text.includes("program")) {
        this.stands(id, { writing: true });
        this.says(id, "writing", "an agent writes its checks");
        this.says(id, "checks", 'rhizo-checks = 1\n\n[[check]]\nprints = "2\\n3\\n5\\n"');
        this.says(id, "writing", "another writes the program");
        this.says(id, "writing", "try 1:");
        this.says(
          id,
          "writing",
          'FAILED check 1: it printed something else\nexpected  "2\\n3\\n5"',
        );
        return Response.json({ task: id });
      }
      if (group) {
        const outside = [{ what: "memory", asks: "128 MiB", allowed: "64 MiB" }];
        this.says(id, "sheet", "within", { sheet, made: 1 });
        this.says(id, "sheet", "first", { sheet, outside });
        this.says(id, "sheet", "second", { sheet, outside });
        return Response.json({ task: id });
      }
      this.says(id, "sheet", "primes", { sheet: { ...sheet, args: ["-e", "1"] }, why: null });
      const wrong = "`memory` is a size such as 256M";
      this.says(id, "sheet", "primes", { sheet: { ...sheet, memory: "lots" }, why: wrong });
      const answer = this.says(id, "turn", "", { total_ns: 2e9, model_ns: 2e9, agent_ns: 2e9 });
      this.stands(id, { answer });
      return Response.json({ task: id });
    }
    if (asked.do === "new") {
      id = Math.max(0, ...this.tasks.keys()) + 1;
      this.stands(id, {
        name: asked.text.split("\n")[0]!,
        state: "working",
        busy_ms: 0,
        model: asked.model ?? this.models?.given,
      });
    }
    const n = this.says(id, "waiting", asked.text, { by: asked.by });
    if (this.tasks.get(id)?.state === "unstarted") return Response.json({ n });
    const before = this.turns.get(id) ?? Promise.resolve();
    this.turns.set(
      id,
      before.then(() => this.answer(id, asked.text, n, asked.by)),
    );
    return Response.json(asked.do === "new" ? { task: id } : { n });
  }

  private administer(asked: Asked): Response {
    const { models } = this;
    if (!["models", "unload", "new-with", "model"].includes(asked.do)) return this.command(asked);
    if (!models) return new Response(null, { status: 403 });
    if (asked.do === "models") return Response.json(models);
    const refuse = (why: string) => Response.json({ why }, { status: 409 });
    if (asked.do === "unload") {
      const all = [...this.tasks.values()].filter((t) => t.model === asked.model);
      const answers = all.find((t) => t.state === "working");
      if (answers) return refuse(`it is answering in “${answers.name}”: wait until it ends`);
      const tasks = all.map((t) => ({ task: t.id, name: t.name, known: true }));
      if (tasks.length && asked.confirm !== "a number")
        return Response.json({ confirm: "a number", tasks });
      models.models = models.models.map((m) =>
        m.name === asked.model ? { ...m, loaded: null } : m,
      );
      return Response.json({});
    }
    if (!models.models.some((m) => m.name === asked.model && !m.hosted))
      return refuse("the model server does not have that model now");
    if (asked.do === "new-with") return this.command({ ...asked, do: "new" });
    const id = asked.task!;
    if (this.tasks.get(id)?.state === "working")
      return refuse("it is answering: wait until it ends");
    this.says(id, "model", asked.model!);
    this.stands(id, { model: asked.model });
    return Response.json({});
  }

  private events(over: AbortSignal): Response {
    const { listeners, tasks, sessions } = this;
    const body = new ReadableStream<Uint8Array>({
      start(to) {
        const line = (event?: Event) =>
          to.enqueue(new TextEncoder().encode(`${event ? JSON.stringify(event) : ""}\n`));
        line({ fresh: true, tasks: [...tasks.values()], ...(sessions && { shared: true }) });
        listeners.add(line);
        const pulse = setInterval(line, 1000);
        over.addEventListener("abort", () => {
          clearInterval(pulse);
          listeners.delete(line);
          to.close();
        });
      },
    });
    return new Response(body);
  }

  /** How many pages hear what happens. */
  get heard(): number {
    return this.listeners.size;
  }

  /** Serves it, `secure` as on a local network: there "pretend" is the
   * password, and each token is a name. */
  serve(port: number, secure = false) {
    const token = (request: Request) => request.headers.get("X-Rhizo-Token") ?? "";
    const inside = (name: string) => this.sessions?.some((s) => s.name === name);
    const mine = async (request: Request, does: () => Response | Promise<Response>) => {
      if (this.down) return new Response(null, { status: 500 });
      const known = secure ? inside(token(request)) : token(request) === this.token;
      return known ? does() : new Response(null, { status: 403 });
    };
    return Bun.serve({
      port,
      hostname: "127.0.0.1",
      idleTimeout: 0,
      development: { hmr: true },
      ...(secure && { tls: { cert: PEM("upstream.pem"), key: PEM("upstream.key") } }),
      routes: {
        "/": page,
        "/enter": {
          POST: async (request) => {
            const asked = (await request.json()) as { secret: string; name: string };
            if (secure) {
              if (this.tired) return new Response(null, { status: 429 });
              if (asked.secret !== "pretend") return new Response(null, { status: 403 });
              const { name } = asked;
              const address = "192.168.1.9";
              const session = { id: name, you: true, name, address, since_ms: Date.now() };
              this.sessions = [...(this.sessions ?? []), session];
              return Response.json({ token: name });
            }
            if (!this.secret || asked.secret !== this.secret)
              return new Response(null, { status: 403 });
            this.secret = "";
            return Response.json({ token: this.token });
          },
        },
        "/events": (request) => mine(request, () => this.events(request.signal)),
        "/task": (request) =>
          mine(request, async () => {
            await this.held;
            const id = Number(new URL(request.url).searchParams.get("id"));
            return Response.json({ said: this.said.filter((s) => s.task === id) });
          }),
        "/picture": (request) =>
          mine(request, () => {
            const of = this.pictures[new URL(request.url).searchParams.get("at")!];
            return of ? new Response(of) : Response.json({ why: "there is none" }, { status: 409 });
          }),
        "/files": (request) =>
          mine(request, () => {
            const at = new URL(request.url).searchParams.get("at");
            if (typeof this.files === "string")
              return Response.json({ why: this.files }, { status: 409 });
            return Response.json(at === null ? this.files : this.contents[at]);
          }),
        "/administer": {
          POST: (request) =>
            mine(request, async () => {
              if (secure) throw new Error("a guest asks to administer");
              return this.administer((await request.json()) as Asked);
            }),
        },
        "/do": {
          POST: (request) =>
            mine(request, async () => {
              const asked = (await request.json()) as Asked;
              if (secure) asked.by = token(request);
              try {
                if (asked.do === "new") await this.begins;
              } catch {
                return new Response(null, { status: 500 });
              }
              return this.command(asked);
            }),
        },
      },
    });
  }
}

if (import.meta.main) {
  const pretend = new Pretend();
  console.log(`${pretend.serve(7447).url}#pretend`);
  await pretend.play(await recording(process.argv[2] ?? "conversation"));
}
