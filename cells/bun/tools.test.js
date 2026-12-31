// `bun test ./cells/bun/`: the tools' server as its agent sees it.

import { beforeAll, expect, spyOn, test } from "bun:test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { answer, channelAfter, start } from "./tools.js";

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "rhizo-tools-"));
let id = 0;

async function call(tool, args) {
  const reply = JSON.parse(await answer(JSON.stringify({ id: ++id, tool, ...args })));
  expect(reply.id).toBe(id);
  return reply;
}
const js = async (code, seconds = 5) => (await call("run_js", { code, seconds })).output;

beforeAll(start);

test("the first reply says that it is", async () => {
  expect((await call("run_js", { code: "1" })).first).toBe(true);
  expect((await call("run_js", { code: "1" })).first).toBeUndefined();
});

test("a last expression shows its value, and what is printed comes first", async () => {
  expect(await js("console.log('a', {b: 1}); 6 * 7")).toBe("a { b: 1 }\n42\n");
  expect(await js("process.stdout.write('x')")).toStartWith("x");
  expect(await js("const shown = 1;")).toBe("1\n");
  expect(await js("undefined")).toBe("(no output)");
});

test("a snippet may return its value as a function does", async () => {
  expect(await js("return Math.sqrt(16)")).toBe("4\n");
  expect(await js("const root = 5;\nreturn { root }")).toBe("{ root: 5 }\n");
  expect(await js("return 0")).toBe("0\n");
  expect(await js("return")).toBe("(no output)");
  expect(await js("root")).toBe("5\n");
});

test("a promise at the end is waited for", async () => {
  expect(await js("(async () => { await Bun.sleep(5); console.log('in'); return 3 })()")).toBe("in\n3\n");
  expect(await js("Promise.reject(new Error('no'))")).toContain("no");
});

test("TypeScript, await and import work, and names stay", async () => {
  expect(await js("const n: number = 5; let s = 'a';")).toBe("'a'\n");
  expect(await js("const n: number = 6; n + s")).toBe("'6a'\n");
  expect(await js("await Bun.sleep(1); import { join } from 'node:path'; join('a', 'b')")).toBe("'a/b'\n");
  expect(await js("require('node:path').basename('/a/c')")).toBe("'c'\n");
});

test("errors are told", async () => {
  expect(await js("null.x")).toContain("TypeError");
  const own = await js("function f() { null.x }\nf()");
  expect(own).toContain("at f ");
  expect(own).not.toContain("tools.js");
  expect(await js("throw 3")).toBe("error: 3\n");
  expect(await js("console.log(7); null.x")).toMatch(/^error: [^]*TypeError[^]*\nPrinted before that:\n7\n$/);
  expect(await js("Bun.sleepSync(5000)")).toContain("Bun.sleep(ms)");
  expect(await js("let let let")).not.toBe("(no output)");
});

test("output is cut", async () => {
  const left = (n) => `\n[${n} characters left out: this is not the whole output]\n`;
  const print = (text) => js(`void process.stdout.write(${text})`);
  const [a, b] = ["a".repeat(2000), "b".repeat(2000)];
  expect(await print("'a'.repeat(2000) + 'b'.repeat(2000)")).toBe(a + b);
  expect(await print("'a'.repeat(2000) + 'x' + 'b'.repeat(2000)")).toBe(a + left(1) + b);
  // In many parts, more than is held meanwhile.
  const parts = "console.log('first'); for (let i = 0; i < 1e5; i++) console.log(i); console.log('total 7')";
  const long = await js(parts);
  expect(long).toMatch(/^first\n0\n1\n[^]*\n99999\ntotal 7\n$/);
  expect(long).toContain(left(6 + 588890 + 8 - 4000));
  // A character that a cut falls into is left out whole, at either end.
  const cut = await print("'a'.repeat(1999) + '\u{1F600}' + 'x' + '\u{1F600}' + 'b'.repeat(1999)");
  expect(cut).toBe(a.slice(1) + left(5) + b.slice(1));
  expect(await print("'a'.repeat(1999) + '\u{1F600}'")).toBe(`${a.slice(1)}\u{1F600}`);
  // An error comes first, and what was printed last stays.
  const failed = await js("console.log('x'.repeat(5000)); console.log('last'); throw 3");
  expect(failed).toStartWith("error: 3\nPrinted before that:\nxxx");
  expect(failed).toContain(left("error: 3\nPrinted before that:\n".length + 5006 - 4000));
  expect(failed).toEndWith("x\nlast\n");
});

test("a loop is stopped and variables are kept", async () => {
  await js("var kept = 7");
  for (const loop of ["while (true) {}", "for (;;) try { for (;;) {} } catch {}"]) {
    expect(await js(`console.log('in'); ${loop}`, 0.3)).toBe(
      "in\n[stopped after 0.3 seconds; variables and files are kept]",
    );
  }
  expect(await js("kept")).toBe("7\n");
});

test("what a loop cannot be stopped in costs the variables, not the files", async () => {
  for (const stuck of [
    "(async () => { for (;;) await 1 })(); await new Promise(() => {})",
    "await new Promise(() => {})",
    "new Promise(() => {})",
    "setTimeout(() => { throw new Error('late') }, 1); await Bun.sleep(3000)",
    "process.exit(3)",
  ]) {
    await js(`var lost = 1; await Bun.write('${dir}/kept', 'here')`);
    expect(await js(stuck, 0.3)).toContain("files are kept, variables are lost");
    expect(await js(`typeof lost + await Bun.file('${dir}/kept').text()`)).toBe("'undefinedhere'\n");
  }
}, 30000);

test("files are written, added to, read and listed", async () => {
  const name = `${dir}/new/deep/f.txt`;
  expect((await call("write_file", { path: name, content: "ñ1" })).output).toBe(`wrote 2 characters to ${name}`);
  expect((await call("write_file", { path: name, content: "2", append: true })).output).toBe(`added 1 characters to ${name}`);
  expect((await call("read_file", { path: name })).output).toBe("ñ12");
  expect(await js(`await Bun.file('${name}').text()`)).toBe("'ñ12'\n");
  expect((await call("list_dir", { path: `${dir}/new` })).output).toBe("deep/");
  expect((await call("read_file", { path: `${dir}/none` })).error).toContain("ENOENT");
  await call("write_file", { path: name, content: "ñ".repeat(9000) });
  expect((await call("read_file", { path: name })).output).toBe(`${"ñ".repeat(8000)}\n[truncated]`);
});

test("every message gets a reply that fits one", async () => {
  for (const bad of ["", "[", "null", "3", "{}", '{"id": 1, "tool": "toString"}', '{"id": 1, "tool": "write_file"}']) {
    expect(JSON.parse(await answer(bad)).error).toBeString();
  }
  await call("write_file", { path: `${dir}/zeros`, content: "\u0000".repeat(16000) });
  const reply = await answer(JSON.stringify({ id: 1, tool: "read_file", path: `${dir}/zeros` }));
  expect(Buffer.byteLength(reply)).toBeLessThanOrEqual(64 << 10);
});

test("a copy looks for its channel often at first", async () => {
  let [names, copy] = [["tools-1", "tools-2"], "the first"];
  const [slept, gone] = [[], []];
  const spies = [
    spyOn(fs, "readdirSync").mockImplementation(() => names),
    spyOn(fs, "readFileSync").mockImplementation(() => copy),
    spyOn(fs, "unlinkSync").mockImplementation((at) => gone.push(at)),
    spyOn(Bun, "sleep").mockImplementation(async (ms) => {
      slept.push(ms);
      if (slept.length === 200) copy = "a copy";
      if (slept.length === 210) names = ["tools-3", "tools-4"];
    }),
  ];
  try {
    expect(await channelAfter(2)).toBe(4);
  } finally {
    for (const spy of spies) spy.mockRestore();
  }
  expect(gone).toEqual(["/run/rhizo/chan/tools-3"]);
  expect([slept[0], slept[199], slept[209]]).toEqual([1, 20, 1]);
});
