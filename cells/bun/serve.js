// `Bun.serve` answering a client on the cell's own loopback (spec
// `workloads`, change `add-bun-workload`), the same on Linux and in a cell.
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  async fetch(request) {
    const { n } = await request.json();
    return Response.json({ path: new URL(request.url).pathname, twice: 2 * n });
  },
});
const reply = await fetch(`http://127.0.0.1:${server.port}/tool`, {
  method: "POST",
  body: JSON.stringify({ n: 21 }),
});
console.log(`served: ${reply.status} ${await reply.text()}`);
await server.stop(true);
