// What the page asks of `rhizo web` (design D3 and D4 of `add-web-chat`).

/** A conversation with an agent, as the server tells it. */
export type Task = {
  id: number;
  name: string;
  state: "working" | "idle" | "ended";
  /** How long it has worked on what it does, while it does. */
  busy_ms: number | null;
  /** The number of its last answer's end, 0 before there is one. */
  answer: number;
  /** The first of what was said is not kept any more. */
  cut: boolean;
};

/** Something said in a task. Numbers go up in the order things were said. */
export type Said = {
  task: number;
  n: number;
  kind: "waiting" | "you" | "unsent" | "text" | "tool" | "args" | "result" | "turn" | "end";
  text: string;
  /** The message that waited, which this takes the place of. */
  was?: number;
  /** Why a message was not sent. */
  why?: string;
  /** Of a turn: all its time, the model's, and the agent's with the model's. */
  total_ns?: number;
  model_ns?: number;
  agent_ns?: number;
};

/** A line of `GET /events`: how all stands, first, then each change. */
export type Event = { tasks: Task[]; fresh: boolean } | { task: Task } | { said: Said };

/** The server does not know this browser: a new link is needed. */
export class Outside extends Error {}

export class Server {
  constructor(
    /** Where it is: the page's own origin. */
    private at: string,
    private storage: Pick<Storage, "getItem" | "setItem">,
  ) {}

  /** Uses up the secret of a link. */
  async enter(secret: string): Promise<void> {
    const reply = await fetch(`${this.at}/enter`, {
      method: "POST",
      body: JSON.stringify({ secret }),
    });
    if (reply.status === 403) throw new Outside();
    if (!reply.ok) throw new Error(`status ${reply.status}`);
    const { token } = (await reply.json()) as { token: string };
    this.storage.setItem("token", token);
  }

  /** What happens, until the connection ends. */
  async *events(): AsyncGenerator<Event> {
    const reply = await fetch(`${this.at}/events`, {
      headers: { "X-Rhizo-Token": this.storage.getItem("token") ?? "" },
    });
    if (reply.status === 403) throw new Outside();
    if (!reply.ok || !reply.body) throw new Error(`status ${reply.status}`);
    let rest = "";
    const text = reply.body.pipeThrough(new TextDecoderStream());
    for await (const piece of text) {
      const lines = (rest + piece).split("\n");
      rest = lines.pop() ?? "";
      for (const line of lines) if (line) yield JSON.parse(line) as Event;
    }
  }
}
