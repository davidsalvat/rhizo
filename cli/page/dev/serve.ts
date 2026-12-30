// A pretend `rhizo web`, to work on the page with no VM, no model and no
// Rust: `bun run dev`. It plays a recording of what the real one sends.
// No part of it is in `rhizo`.

import page from "../index.html";
import type { Event } from "../src/server.ts";

/** A line of a recording: an event, and how long after the one before. */
type Step = { after: number; event: Event };

export async function recording(name: string): Promise<Step[]> {
  const text = await Bun.file(`${import.meta.dir}/recordings/${name}.jsonl`).text();
  return text
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as Step);
}

/** Serves the page and plays `steps` to whoever opens it. */
export function serve(steps: Step[], port: number) {
  const token = "pretend";
  let secret = "pretend";
  return Bun.serve({
    port,
    hostname: "127.0.0.1",
    development: { hmr: true },
    routes: {
      "/": page,
      "/enter": {
        async POST(request) {
          const asked = (await request.json()) as { secret: string };
          if (!secret || asked.secret !== secret) return new Response(null, { status: 403 });
          secret = "";
          return Response.json({ token });
        },
      },
      "/events": (request) => {
        if (request.headers.get("X-Rhizo-Token") !== token)
          return new Response(null, { status: 403 });
        async function* play() {
          for (const { after, event } of steps) {
            await Bun.sleep(after);
            yield `${JSON.stringify(event)}\n`;
          }
          // The real one goes on until one of the two leaves.
          await new Promise((end) => request.signal.addEventListener("abort", end));
        }
        return new Response(play() as unknown as BodyInit);
      },
    },
  });
}

if (import.meta.main) {
  const server = serve(await recording(process.argv[2] ?? "twenty-tasks"), 7447);
  console.log(`${server.url}#pretend`);
}
