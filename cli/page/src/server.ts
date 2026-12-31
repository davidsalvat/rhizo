// What the page asks of `rhizo web` (design D3 and D4 of `add-web-chat`).

/** A conversation with an agent, as the server tells it. */
export type Task = {
  id: number;
  name: string;
  state: "working" | "idle" | "unstarted" | "suspended" | "ended";
  /** Why its agent did not start, while none has. */
  why?: string;
  /** Whether what it works on can be stopped, or why not. */
  stop?: boolean;
  no_stop?: string;
  /** The task it is an idea of, and whether another was gone on with. */
  of?: number;
  aside?: boolean;
  /** What line of what task it explains, whether that goes with the next
   * message there, and whether it went; and the place in that answer, if it was
   * pointed at. */
  explains?: { task: number; n: number; pinned: boolean; given: boolean; place?: string };
  /** The first of the tasks that are copies of each other, if not itself: one
   * model is that of all. */
  family?: number;
  /** How long it has worked on what it does, while it does. */
  busy_ms: number | null;
  /** The number of its last answer's end, 0 before there is one. */
  answer: number;
  /** The number of its last correction, if it made one. */
  corrected?: number;
  /** The first of what was said is not kept any more. */
  cut: boolean;
  /** Its agent is known to have no tools. */
  bare: boolean;
  /** Its copies have what snippets kept. */
  keeps?: boolean;
  /** It is a cell made from a sheet: it prints, and nothing is written to it. */
  made?: boolean;
  /** Its agent only proposes cells. */
  designer?: boolean;
  /** Others are writing the program of one it proposed. */
  writing?: boolean;
  /** The group it proposes them for. */
  group?: string | null;
  /** Its model, if it began here. */
  model?: string;
};

/** A model of the model server. All its text is a stranger's. */
export type Model = {
  name: string;
  /** Its bytes on disk. */
  size: number | null;
  parameters: string;
  quantization: string;
  /** It does not run on the server's computer. */
  hosted: boolean;
  /** Whether it calls tools, if that is known. */
  tools: boolean | null;
  /** Whether it would fit in the graphics cards: an estimate. */
  fits: "yes" | "beside" | "larger" | "unknown";
  loaded: { size: number; card: number; context: number | null; until: string } | null;
};

/** What unloading a model takes from: the tasks, and whether each is known to
 * use it. `confirm` works once, for a minute. */
export type Affected = {
  confirm: string;
  tasks: { task: number; name: string; known: boolean }[];
};

export type Models = {
  /** What the server tells: all, names alone, or nothing. */
  kind: "ollama" | "names" | "none";
  /** The model of a task for which none is chosen. */
  given: string;
  models: Model[];
  /** It has more than these. */
  cut: boolean;
};

/** What a cell is made from, as its form has it: empty is left out. */
export type Sheet = {
  name: string;
  purpose: string;
  program: string;
  image: string;
  args: string[];
  memory: string;
  cpus: string;
  "cpu-time": string;
  ends: string;
  unused: string;
  network: string;
  files: { from: string; at: string }[];
  skills: string[];
  /** Of an agent to talk to, which has no program of its own. */
  model?: Reached;
};

/** A model, and the address of its server. */
export type Reached = { name: string; server: string };

/** What of a sheet the rules of its group do not allow. */
export type Beyond = { what: string; asks: string; allowed: string };

/** What the server read in a sheet: all that its cell gets. */
export type Card = {
  name: string;
  /** What an approval names. */
  code: string;
  rows: [string, string][];
  outside: Beyond[];
  asked: boolean;
};

export type Choices = {
  images: string[];
  skills: { name: string; description: string; asks: string }[];
  groups: string[];
  models: Reached[];
  /** Those kept to be made again. */
  kept: Sheet[];
};

/** What a group's cells may have without asking, as its form has it. */
export type Rules = {
  name: string;
  memory: string;
  cpus: string;
  "cpu-time": string;
  cells: string;
  network: string;
  "each-memory": string;
  "each-cpus": string;
  programs: string[];
  images: string[];
  skills: string[];
  /** Each a name and its server's address, with a space between. */
  models: string[];
};

export type Widening = { code: string; rows: [string, string, string][] };

export type RulesCard = Pick<Card, "name" | "code" | "rows">;

/** A group whose rules are kept: how many cells it has while it runs, and the
 * most it may have. */
export type Group = RulesCard & { cells: number | null; most: number };

/** Something in a task's cell. All its text is a stranger's. */
export type File = {
  path: string;
  /** What the server knows it by. */
  at: string;
  kind: "file" | "directory" | "link" | "other" | "mount";
  size: number | null;
  /** What became of it since the task began, if something did. */
  change: "added" | "changed" | "removed" | null;
};

/** `why` it is not known what changed, if so; `more` files are there. */
export type Files = { files: File[]; more: boolean; why?: string };

/** What is in a file, or why it is not shown. */
type Content = { text?: string; why?: string };

/** What is in a file now, and what was when the task began. */
export type Both = { is: Content; was: Content | null };

/** How much of an answer somebody wants. */
export type Level = "quick" | "normal" | "detailed";

/** Something said in a task. Numbers go up in the order things were said. */
export type Said = {
  task: number;
  n: number;
  kind:
    | "waiting"
    | "you"
    | "unsent"
    | "stopped"
    | "thought"
    | "review"
    | "text"
    | "correction"
    | "explain"
    | "reply"
    | "tool"
    | "args"
    | "result"
    | "sheet"
    | "writing"
    | "checks"
    | "program"
    | "model"
    | "turn"
    | "end";
  text: string;
  /** The name of who wrote it, if they came in from a local network. */
  by?: string;
  /** It asked for all the detail. */
  detailed?: boolean;
  /** The message that waited, which this takes the place of. */
  was?: number;
  /** Why a message was not sent, or what of a sheet is wrong. */
  why?: string | null;
  /** What the form has of a cell that the agent proposes. */
  sheet?: Sheet;
  /** Of a sheet within the rules of its group: the task of its cell. */
  made?: number;
  /** Of a sheet that waits for its owner: what the rules do not allow. */
  outside?: Beyond[];
  /** What its owner said: the task of its cell, or no; or nobody in a day. */
  answer?: number | "no" | "late";
  /** Of a turn: all its time, the model's, and the agent's with the model's. */
  total_ns?: number;
  model_ns?: number;
  agent_ns?: number;
  /** How long after its message a thought came that begins the thinking, or
   * what ends it. */
  at_ms?: number;
};

/** What goes on line `n` of a task, after the first `at` of its text. */
export type More = { task: number; n: number; at: number; text: string };

/** A line of `GET /events`: how all stands, first, then each change. */
export type Event =
  | { tasks: Task[]; fresh: boolean; shared?: boolean; page?: string }
  | { task: Task }
  | { gone: number }
  | { said: Said }
  | { more: More };

/** Somebody inside: one on the server's computer has no name. */
export type Session = {
  id: string;
  you: boolean;
  name: string | null;
  address: string | null;
  since_ms: number;
};

/** The server does not know this browser: a new link is needed. */
export class Outside extends Error {}

/** The server does not do what was asked, and says why. */
export class Refused extends Error {}

export class Server {
  /** Whether this browser comes from a local network: only that is served over
   * TLS. The server knows by itself; this is for what the page shows. */
  readonly guest: boolean;

  constructor(
    /** Where it is: the page's own origin. */
    private at: string,
    private storage: Pick<Storage, "getItem" | "setItem">,
  ) {
    this.guest = at.startsWith("https:");
  }

  /** Uses up the secret of a link, or comes in as `name` with the password. */
  async enter(secret: string, name?: string): Promise<void> {
    const reply = await fetch(`${this.at}/enter`, {
      method: "POST",
      body: JSON.stringify({ secret, name }),
    });
    if (reply.status === 403) throw new Outside();
    if (reply.status === 429)
      throw new Refused("Too many wrong passwords were tried. Wait a minute, then try again.");
    if (reply.status === 400) throw new Refused("A name has 1 to 32 characters.");
    if (!reply.ok) throw new Error(`status ${reply.status}`);
    const { token } = (await reply.json()) as { token: string };
    this.storage.setItem("token", token);
  }

  private async ask(path: string, more?: RequestInit): Promise<Response> {
    const reply = await fetch(this.at + path, {
      ...more,
      headers: { "X-Rhizo-Token": this.storage.getItem("token") ?? "" },
    });
    if (reply.status === 403) throw new Outside();
    if (reply.status === 409) throw new Refused(((await reply.json()) as { why: string }).why);
    if (!reply.ok) throw new Error(`status ${reply.status}`);
    return reply;
  }

  /** One that only a browser of the server's computer may ask, by the table of
   * `cli/src/web/commands.rs`. */
  private administer<Answer>(command: object): Promise<Answer> {
    return this.do(command, "/administer");
  }

  private async do<Answer>(command: object, path = "/do"): Promise<Answer> {
    const reply = await this.ask(path, { method: "POST", body: JSON.stringify(command) });
    return (await reply.json()) as Answer;
  }

  /** Who is inside. */
  async sessions(): Promise<Session[]> {
    return (await this.do<{ sessions: Session[] }>({ do: "sessions" })).sessions;
  }

  async endSession(id: string): Promise<void> {
    await this.do({ do: "end-session", id });
  }

  /** Starts a task with its first message, and with `model` if one was
   * chosen: its number. */
  async start(text: string, level: Level, model?: string): Promise<number> {
    const command = { text, level, model };
    const { task } =
      model === undefined
        ? await this.do<{ task: number }>({ do: "new", ...command })
        : await this.administer<{ task: number }>({ do: "new-with", ...command });
    return task;
  }

  /** Has `model` answer in a task from its next question on. */
  async change(task: number, model: string): Promise<void> {
    await this.administer({ do: "model", task, model });
  }

  /** Has the model server unload `model`. If tasks may use it, only with the
   * number that the first request got, which names them. */
  unload(model: string, confirm?: string): Promise<Partial<Affected>> {
    return this.administer({ do: "unload", model, confirm });
  }

  /** What there is to choose from, for who may. */
  models(): Promise<Models> {
    return this.administer({ do: "models" });
  }

  /** Sends a message to a task: the message's number. */
  async say(task: number, text: string, level: Level): Promise<number> {
    return (await this.do<{ n: number }>({ do: "say", task, text, level })).n;
  }

  /** What the form of a cell offers. */
  choices(): Promise<Choices> {
    return this.administer({ do: "choices" });
  }

  /** Starts a task whose agent proposes the cell for `text`: its number. */
  async design(text: string, group: string): Promise<number> {
    return (await this.administer<{ task: number }>({ do: "design", text, group })).task;
  }

  /** Has the suspended cell of a task go on. */
  async wake(task: number): Promise<void> {
    await this.do({ do: "wake", task });
  }

  /** Answers the sheet in line `n` of a task. */
  async answer(task: number, n: number, answer: "once" | "no"): Promise<void> {
    await this.administer({ do: "answer", task, n, answer });
  }

  /** What "always" would change of the rules, before and after. */
  widening(task: number, n: number): Promise<Widening> {
    return this.administer({ do: "answer", task, n, answer: "always" });
  }

  /** Allows it always: the change seen, which has `code`. */
  async widen(task: number, n: number, code: string): Promise<void> {
    await this.administer({ do: "answer", task, n, answer: "always", code });
  }

  /** The card of `sheet`: nothing is made. */
  card(sheet: Sheet, group: string): Promise<Card> {
    return this.administer({ do: "sheet", sheet, group });
  }

  /** Makes the cell whose card has `code`: the number of its task. */
  async make(sheet: Sheet, group: string, code: string): Promise<number> {
    return (await this.administer<{ task: number }>({ do: "make", sheet, group, code })).task;
  }

  /** Keeps `sheet`, of which one saw the card with `code`. */
  async keep(sheet: Sheet, group: string, code: string): Promise<void> {
    await this.administer({ do: "keep", sheet, group, code });
  }

  async forget(name: string): Promise<void> {
    await this.administer({ do: "forget", name });
  }

  async groups(): Promise<Group[]> {
    return (await this.administer<{ groups: Group[] }>({ do: "groups" })).groups;
  }

  /** The card of `rules`: nothing is started. */
  rules(rules: Rules): Promise<RulesCard> {
    return this.administer({ do: "rules", rules });
  }

  /** Starts the group of these rules, or of those kept by its name, whose card
   * has `code`. */
  async startGroup(of: { rules: Rules } | { group: string }, code: string): Promise<void> {
    await this.administer({ do: "start-group", ...of, code });
  }

  /** What a group did since it started, in rows. */
  async summary(group: string): Promise<Card["rows"]> {
    return (await this.administer<{ rows: Card["rows"] }>({ do: "summary", group })).rows;
  }

  /** Ends a group and all its cells. */
  async stopGroup(group: string): Promise<void> {
    await this.administer({ do: "stop-group", group });
  }

  /** Tries again to start the agent of a task. */
  async startAgain(task: number): Promise<void> {
    await this.do({ do: "start", task });
  }

  /** Stops the answer of a task, which goes on from before its message: that
   * message. */
  async stop(task: number): Promise<string> {
    return (await this.do<{ text: string }>({ do: "stop", task })).text;
  }

  /** Tries each of `texts` in a copy of a task: their tasks. */
  async ideas(task: number, texts: string[], level: Level): Promise<number[]> {
    return (await this.do<{ tasks: number[] }>({ do: "ideas", task, texts, level })).tasks;
  }

  /** Explains what line `n` of a task offers in a copy of it: its task. */
  async explain(task: number, n: number): Promise<number> {
    return (await this.do<{ task: number }>({ do: "explain", task, n })).task;
  }

  /** Explains `words` of the answer of a task that ends at line `n`, or answers
   * `text` about them. */
  async explainPointed(
    task: number,
    about: {
      n: number;
      words: string;
      around: string;
      place: string;
      text: string;
      level: Level;
    },
  ): Promise<number> {
    return (await this.do<{ task: number }>({ do: "explain", task, ...about })).task;
  }

  /** Has what a task explains go with the next message, or not. */
  async pin(task: number, on: boolean): Promise<void> {
    await this.do({ do: "pin", task, on });
  }

  /** Goes on with an idea in the place of the task it is of. */
  async use(task: number): Promise<void> {
    await this.do({ do: "use", task });
  }

  /** Makes an idea that was set aside a task again. */
  async bringBack(task: number): Promise<void> {
    await this.do({ do: "bring-back", task });
  }

  /** Ends the agent of a task, and forgets all that was said in it. */
  async delete(task: number): Promise<void> {
    await this.do({ do: "delete", task });
  }

  /** What was said in a task. */
  async task(id: number): Promise<Said[]> {
    const reply = await this.ask(`/task?id=${id}`);
    return ((await reply.json()) as { said: Said[] }).said;
  }

  /** The picture `path` among the files of a task. */
  async picture(task: number, path: string): Promise<Blob> {
    const bytes = new TextEncoder().encode(path.startsWith("/") ? path : `/${path}`);
    const at = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
    return (await this.ask(`/picture?id=${task}&at=${at}`)).blob();
  }

  /** The files of a task. */
  async files(task: number): Promise<Files> {
    return (await (await this.ask(`/files?id=${task}`)).json()) as Files;
  }

  /** What is in the file of a task that its list has as `at`. */
  async file(task: number, at: string): Promise<Both> {
    return (await (await this.ask(`/files?id=${task}&at=${at}`)).json()) as Both;
  }

  /** What happens, until the connection or `signal` ends it. */
  async *events(signal?: AbortSignal): AsyncGenerator<Event> {
    const reply = await this.ask("/events", { signal });
    if (!reply.body) return;
    let rest = "";
    const text = reply.body.pipeThrough(new TextDecoderStream());
    for await (const piece of text) {
      const lines = (rest + piece).split("\n");
      rest = lines.pop() ?? "";
      for (const line of lines) if (line) yield JSON.parse(line) as Event;
    }
  }
}
