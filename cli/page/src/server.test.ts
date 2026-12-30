import { expect, test } from "bun:test";
import { recording, serve } from "../dev/serve.ts";
import { Outside, Server } from "./server.ts";

function storage() {
  const kept = new Map<string, string>();
  return {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  };
}

test("a link lets one browser in, which then hears what happens", async () => {
  const steps = (await recording("twenty-tasks")).map((step) => ({ ...step, after: 1 }));
  using site = serve(steps, 0);
  const at = site.url.origin;
  const page = new Server(at, storage());
  await expect(page.events().next()).rejects.toBeInstanceOf(Outside);
  await page.enter("pretend");
  const events = page.events();
  for (const step of steps) expect((await events.next()).value).toEqual(step.event);
  await events.return(undefined);
  await expect(new Server(at, storage()).enter("pretend")).rejects.toBeInstanceOf(Outside);
});

test("a server with no place has not used the link up", async () => {
  using full = Bun.serve({ port: 0, fetch: () => new Response(null, { status: 503 }) });
  const entering = new Server(full.url.origin, storage()).enter("pretend");
  await expect(entering).rejects.not.toBeInstanceOf(Outside);
});
