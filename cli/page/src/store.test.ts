import { expect, test } from "bun:test";
import { Pretend, recording } from "../dev/serve.ts";
import { type Event, type Said, Server } from "./server.ts";
import { Store } from "./store.ts";

test("a page nobody sees looks and lets go of its connection", async () => {
  const pretend = new Pretend();
  await pretend.play((await recording("twenty-tasks")).slice(0, 1));
  using site = pretend.serve(0);
  const kept = new Map<string, string>();
  const storage = {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  };
  let seen = false;
  const store = new Store(new Server(site.url.origin, storage), storage, () => seen);
  void store.run("pretend");
  await expect.poll(() => store.tasks.length).toBe(20);
  await expect.poll(() => pretend.heard).toBe(0);
  seen = true;
  store.shown();
  await expect.poll(() => pretend.heard).toBe(1);
  store.end();
  await expect.poll(() => pretend.heard).toBe(0);
});

/** A server whose conversation and events come when a test says so. */
class ByHand extends Server {
  asked: ((said: Said[]) => void)[] = [];
  private next = Promise.withResolvers<Event>();
  constructor() {
    super("", { getItem: () => null, setItem: () => {} });
  }
  override task() {
    return new Promise<Said[]>((resolve) => void this.asked.push(resolve));
  }
  said: PromiseWithResolvers<number>[] = [];
  override say() {
    this.said.push(Promise.withResolvers());
    return this.said.at(-1)!.promise;
  }
  override async *events() {
    for (;;) yield await this.next.promise;
  }
  async tell(event: Event) {
    const { resolve } = this.next;
    this.next = Promise.withResolvers();
    resolve(event);
    await Bun.sleep(1);
  }
}

test("a conversation asked for while words come has each once", async () => {
  const server = new ByHand();
  const store = new Store(server, { getItem: () => null, setItem: () => {} });
  void store.run("");
  const line = (text: string): Said => ({ task: 1, n: 5, kind: "text", text });
  const more = (at: number, text: string): Event => ({ more: { task: 1, n: 5, at, text } });
  const tasks = [
    { id: 1, name: "", state: "idle", busy_ms: null, answer: 0, cut: false, bare: false },
  ];
  const all = { tasks, fresh: false } as Event;
  const texts = () =>
    store
      .open(1)
      .talk.lines()
      .map((l) => l.text);
  await server.tell(all);
  await server.tell(more(3, " two"));
  await server.tell(more(7, " three"));
  // The connection broke, and it asks again: the first reply has a gap.
  await server.tell(all);
  await server.tell(more(13, " four"));
  server.asked[0]!([line("One")]);
  await Bun.sleep(1);
  server.asked[1]!([line("One two three")]);
  await expect.poll(texts).toEqual(["One two three four"]);
  await server.tell(more(18, " five"));
  expect(texts()).toEqual(["One two three four five"]);
  store.end();
});

test("a message told of before the server answers is there once", async () => {
  const server = new ByHand();
  const store = new Store(server, { getItem: () => null, setItem: () => {} });
  void store.run("");
  const tasks = [
    { id: 1, name: "", state: "idle", busy_ms: null, answer: 0, cut: false, bare: false },
  ];
  await server.tell({ tasks, fresh: false } as Event);
  server.asked[0]!([]);
  await Bun.sleep(1);
  const shown = () => {
    const { talk, mine } = store.open(1);
    const own = mine.filter((m) => !m.told).map((m) => m.failed ?? m.text);
    return [...talk.lines().map((l) => l.text), ...own];
  };
  const first = store.say(1, "hello");
  expect(shown()).toEqual(["hello"]);
  await server.tell({ said: { task: 1, n: 5, kind: "waiting", text: "hello" } });
  expect(shown()).toEqual(["hello"]);
  server.said[0]!.resolve(5);
  await first;
  expect(shown()).toEqual(["hello"]);

  // One that somebody else wrote is not it: it is still said that it failed.
  const second = store.say(1, "again");
  await server.tell({ said: { task: 1, n: 6, kind: "waiting", text: "again" } });
  server.said[1]!.reject(new Error());
  await second;
  expect(shown()).toEqual(["hello", "again", "it may not have arrived"]);
  store.end();
});

test("a page that another server answers is loaded again, and one that comes back is not", async () => {
  const server = new ByHand();
  let renewed = 0;
  const kept = { getItem: () => null, setItem: () => {} };
  const store = new Store(server, kept, undefined, () => void renewed++);
  void store.run("");
  const all = (page: string): Event => ({ tasks: [], fresh: true, page });
  await server.tell(all("a"));
  await server.tell(all("a"));
  expect(renewed).toBe(0);
  await server.tell(all("b"));
  expect(renewed).toBe(1);
  store.end();
});
