// The tools of a chat (change `add-chat-tools`, design D2 and D5 to D8): it
// answers `{"id": N, "tool": NAME, ...}` on the newest channel
// `/run/rhizo/chan/tools-K` with `{"id": N, "output" or "error": TEXT}`.
// Snippets run in a thread, which can be ended when they do not end.

import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import * as nodeCrypto from "node:crypto";
import { Console } from "node:console";
import { Writable } from "node:stream";
import { inspect } from "node:util";
import { isMainThread, parentPort, Worker } from "node:worker_threads";

const RHIZO = "/run/rhizo";
const MESSAGE = 64 << 10; // a channel's longest message
const OUTPUT = 4000; // characters of a snippet's output kept, half from each end
const READ = 16000; // bytes of a file or a list kept
const SECONDS = 10;
// The lines of an error's stack that are of this file, not of the snippet.
const OURS = /\n +at (?:runInContext |[^\n]*\/tools\.js:)[^\n]*/g;

// ---- The thread that runs snippets

/** What a snippet prints: all of it, or its two ends, where errors and totals
 * are. A character outside the Basic Multilingual Plane counts as two. */
class Printed {
  start = "";
  rest = "";
  length = 0;
  add(text) {
    this.length += text.length;
    const room = OUTPUT / 2 - this.start.length;
    this.start += text.slice(0, room);
    this.rest += text.slice(room);
    // Not at each line: it copies what it keeps.
    if (this.rest.length > 4 * OUTPUT) this.rest = this.rest.slice(-OUTPUT / 2);
  }
  /** Puts `text` before what was printed so far. */
  addFirst(text) {
    const { start, rest, length } = this;
    this.take();
    this.add(text + start + rest);
    this.length = text.length + length;
  }
  take() {
    let text = this.start + this.rest;
    if (this.length > OUTPUT) {
      // Without the half of a character that a cut leaves.
      const start = this.start.replace(/[\uD800-\uDBFF]$/, "");
      const end = this.rest.slice(-OUTPUT / 2).replace(/^[\uDC00-\uDFFF]/, "");
      const out = this.length - start.length - end.length;
      text = `${start}\n[${out} characters left out: this is not the whole output]\n${end}`;
    }
    this.start = this.rest = "";
    this.length = 0;
    return text;
  }
}

/** The cell's copy generation, new in every copy of it. */
function generation() {
  try {
    return fs.readFileSync(`${RHIZO}/generation`, "hex");
  } catch {
    return "";
  }
}

const numbers = new Uint32Array(512);
let unused = 0;

/** `Math.random` from the system's generator. */
function random() {
  if (unused === 0) {
    crypto.getRandomValues(numbers);
    unused = numbers.length;
  }
  unused -= 2;
  return (numbers[unused] * 2 ** 21 + (numbers[unused + 1] >>> 11)) / 2 ** 53;
}

/** Uses up the random numbers Bun drew ahead, which every copy of this cell
 * has, so that the next ones are new. */
function forgetNumbers() {
  unused = 0;
  for (let i = 0; i < 256; i++) {
    crypto.randomUUID();
    Bun.randomUUIDv7();
  }
  for (let i = 0; i < 1100; i++) nodeCrypto.randomInt(2 ** 40);
}

function runSnippets() {
  const printed = new Printed();
  const print = (chunk, encoding, done) => {
    printed.add(String(chunk));
    (typeof encoding === "function" ? encoding : done)?.();
    return true;
  };
  const stream = new Writable({ decodeStrings: false, write: print });
  process.stdout.write = print;
  process.stderr.write = print;
  // The one call that only the end of the cell would stop.
  Bun.sleepSync = () => {
    throw new Error("Bun.sleepSync is not available: use `await Bun.sleep(ms)`");
  };
  const context = vm.createContext({});
  const inner = new Set(vm.runInContext("Object.getOwnPropertyNames(globalThis)", context));
  for (const name of Object.getOwnPropertyNames(globalThis)) {
    if (!inner.has(name)) context[name] = globalThis[name];
  }
  context.console = new Console(stream, stream);
  context.require = require;
  vm.runInContext("Math", context).random = random;
  const transpiler = new Bun.Transpiler({ loader: "ts", replMode: true });
  let seen = generation();

  async function run(code, seconds) {
    const now = generation();
    if (now !== seen) {
      forgetNumbers();
      seen = now;
    }
    try {
      const result = await vm.runInContext(transpiler.transformSync(code), context, {
        timeout: seconds * 1000,
        importModuleDynamically: (name) => import(name),
      });
      // What a snippet returns itself, as in a function, comes bare.
      const last = result && Object.getPrototypeOf(Object(result)) === null;
      // Models often call an async function and forget to wait for it.
      const value = await (last ? result.value : result);
      if (value !== undefined) printed.add(`${inspect(value)}\n`);
    } catch (e) {
      if (e?.code === "ERR_SCRIPT_EXECUTION_TIMEOUT") {
        printed.add(`[stopped after ${seconds} seconds; variables and files are kept]`);
      } else {
        // First, as whoever reads the answer tells by it that it failed.
        const before = printed.length ? "Printed before that:\n" : "";
        printed.addFirst(`error: ${inspect(e).replace(OURS, "")}\n${before}`);
      }
    }
    return printed.take() || "(no output)";
  }

  parentPort.on("message", async ({ id, code, seconds }) => {
    parentPort.postMessage({ id, output: await run(code, seconds) });
  });
  parentPort.postMessage("up");
}

// ---- The tools

let thread;
let done; // takes the answer to the snippet that runs

/** Starts the thread; the promise ends once it takes snippets. */
function startThread() {
  const worker = new Worker(import.meta.path);
  thread = worker;
  return new Promise((up) => {
    worker.on("message", (m) => (m === "up" ? up() : done?.(m)));
    const ended = (why) => {
      if (thread === worker) done?.({ lost: why });
      up();
    };
    worker.on("error", (e) => ended(String(e?.message ?? e)));
    worker.on("exit", () => ended("it exited"));
  });
}

let snippets = 0;

async function run_js({ code, seconds = SECONDS }) {
  const id = ++snippets;
  let timer;
  const answer = await new Promise((resolve) => {
    done = (m) => (m.lost || m.id === id) && resolve(m);
    timer = setTimeout(
      () => resolve({ lost: `it did not end in ${seconds} seconds` }),
      seconds * 1000 + 1000,
    );
    thread.postMessage({ id, code, seconds });
  });
  clearTimeout(timer);
  done = undefined;
  if (answer.lost === undefined) return answer.output;
  const old = thread;
  thread = undefined;
  await old.terminate();
  await startThread();
  return `[stopped: ${answer.lost}; files are kept, variables are lost]`;
}

/** The first `READ` bytes of `data`, whole characters. */
function cut(data) {
  let end = Math.min(data.length, READ);
  while (end < data.length && end > 0 && (data[end] & 0xc0) === 0x80) end--;
  return data.toString("utf8", 0, end) + (data.length > READ ? "\n[truncated]" : "");
}

function read_file({ path: name }) {
  const file = fs.openSync(name, "r");
  try {
    const data = Buffer.alloc(READ + 1);
    let size = 0;
    for (let n = 1; n > 0 && size < data.length; size += n) {
      n = fs.readSync(file, data, size, data.length - size, null);
    }
    return cut(data.subarray(0, size));
  } finally {
    fs.closeSync(file);
  }
}

function write_file({ path: name, content, append }) {
  fs.mkdirSync(path.dirname(name), { recursive: true });
  (append ? fs.appendFileSync : fs.writeFileSync)(name, content);
  return `${append ? "added" : "wrote"} ${[...content].length} characters to ${name}`;
}

function list_dir({ path: name }) {
  const at = name || "/";
  const names = fs
    .readdirSync(at)
    .sort()
    .map((n) => {
      const is = fs.statSync(path.join(at, n), { throwIfNoEntry: false });
      return is?.isDirectory() ? `${n}/` : n;
    });
  return cut(Buffer.from(names.join("\n"))) || "(empty)";
}

const TOOLS = { run_js, read_file, write_file, list_dir };

/** Makes the server ready to answer. */
export const start = startThread;

let answered = false; // whether this cell, or the one it is a copy of, did

/** The reply to one message, as text that fits one. The first one says so:
 * by it the agent knows a cell that has nothing of an earlier one. */
export async function answer(message) {
  let id = null;
  let reply;
  try {
    const call = JSON.parse(message);
    id = call.id ?? null;
    if (!Object.hasOwn(TOOLS, call.tool)) throw new Error(`no tool named ${call.tool}`);
    reply = { id, output: await TOOLS[call.tool](call) };
  } catch (e) {
    reply = { id, error: String(e?.message ?? e).slice(0, OUTPUT) };
  }
  if (!answered) reply.first = answered = true;
  const text = JSON.stringify(reply);
  if (Buffer.byteLength(text) <= MESSAGE) return text;
  return JSON.stringify({ id, error: "the result does not fit a message: too many control characters" });
}

/** The newest channel of the host's, once there is one after `last`. */
export async function channelAfter(last) {
  let looks = 0;
  for (let seen; ; ) {
    let names = [];
    try {
      names = fs.readdirSync(`${RHIZO}/chan`);
    } catch {} // none given yet
    const numbers = names.map((n) => Number(/^tools-(\d+)$/.exec(n)?.[1] ?? 0));
    const newest = Math.max(...numbers, 0);
    if (newest > last) {
      // Each entry counts as a socket of this cell and of its copies.
      for (const n of numbers) if (n && n < newest) fs.unlinkSync(`${RHIZO}/chan/tools-${n}`);
      return newest;
    }
    // Often just after a copy, whose channel is on its way; then seldom.
    const now = generation();
    looks = now === seen ? looks + 1 : 0;
    seen = now;
    await Bun.sleep(looks < 50 ? 1 : 20);
  }
}

async function serve() {
  await startThread();
  const two = await run_js({ code: "1 + 1" });
  if (two !== "2\n") throw new Error(`the snippets' thread does not run: ${two}`);
  // Mapped, and never read again: a snapshot would hold its bytes. Only
  // where the Bun is this program's own, as `rhizo` says.
  if (process.argv[2] === "--in-a-cell") fs.unlinkSync(process.execPath);
  console.log("warm");
  const buffer = Buffer.alloc(MESSAGE);
  for (let last = 0; ; ) {
    last = await channelAfter(last);
    let channel;
    try {
      channel = await fs.promises.open(`${RHIZO}/chan/tools-${last}`, "r+");
      for (;;) {
        const { bytesRead } = await channel.read(buffer, 0, MESSAGE, null);
        if (bytesRead === 0) break;
        await channel.write(Buffer.from(await answer(buffer.toString("utf8", 0, bytesRead))));
      }
    } catch {
      // The agent's end is gone, or this is a copy: the next channel.
    }
    await channel?.close().catch(() => {});
  }
}

if (!isMainThread) runSnippets();
else if (import.meta.main) await serve();
