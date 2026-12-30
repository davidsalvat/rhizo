// What the page asks of `rhizo web` (design D3 and D4 of `add-web-chat`).

/** A conversation with an agent, as the server tells it. */
export type Task = {
  id: number;
  name: string;
  state: "working" | "answered" | "idle" | "ended";
};

/** A line of `GET /events`: all the tasks, first and after each change. */
export type Event = { tasks: Task[] };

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
    if (!reply.ok) throw new Outside();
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
