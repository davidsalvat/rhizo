import { expect, test } from "bun:test";
import { Pretend, recording } from "../dev/serve.ts";
import { Server } from "./server.ts";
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
