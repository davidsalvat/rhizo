// A task's conversation as the page shows it, from the lines the server
// sends.

import type { More, Said } from "./server.ts";

/** Most of what was said in a task that the page keeps: less than the server
 * (1 MiB), as a browser takes long to draw so much again at each line. */
export const MOST = 256 << 10;

/** What a line takes besides its text. */
const LINE = 64;

const size = (line: Said) => line.text.length + LINE;

/** The last that was said in a task, by number. */
export class Talk {
  /** Whether what was said first is not here any more. */
  cut = false;
  private size = 0;
  private said = new Map<number, Said>();
  /** What took the place of a message that waited, by the message's number. */
  private instead = new Map<number, number>();

  /** Takes a line, which may come twice, and in any order. */
  add(line: Said): void {
    if (this.instead.has(line.n)) return;
    if (line.was !== undefined) {
      const before = this.instead.get(line.was);
      if (before !== undefined && before > line.n) return;
      if (before !== undefined) this.drop(before);
      this.instead.set(line.was, line.n);
      this.drop(line.was);
    }
    // A line only grows: the longer is the later.
    if (line.text.length < (this.said.get(line.n)?.text.length ?? 0)) return;
    this.drop(line.n);
    this.said.set(line.n, line);
    this.size += size(line);
    if (this.size > MOST) this.shrink();
  }

  /** Takes what goes on a line, or what is not here of it. */
  grow({ n, at, text }: More): void {
    const line = this.said.get(n);
    if (!line || at > line.text.length) return;
    this.add({ ...line, text: line.text + text.slice(line.text.length - at) });
  }

  private drop(n: number) {
    const line = this.said.get(n);
    if (!line) return;
    this.size -= size(line);
    this.said.delete(n);
  }

  /** Drops the first lines, more than needed: not for each line again. What
   * was thought, and a review, goes before what was said. */
  private shrink() {
    const lines = this.lines();
    const thought = (l: Said) => l.kind === "thought" || l.kind === "review";
    for (const line of [...lines.filter(thought), ...lines.filter((l) => !thought(l))]) {
      if (this.size <= (MOST / 4) * 3) return;
      this.drop(line.n);
      this.cut ||= !thought(line);
    }
  }

  /** Whether message `n` came, waiting or not. */
  has(n: number): boolean {
    return this.said.has(n) || this.instead.has(n);
  }

  lines(): Said[] {
    return [...this.said.values()].sort((a, b) => a.n - b.n);
  }
}

/** A tool the agent used, as the agent printed it. */
export type Step = { tool: string; args: string[]; result: string[] };

/** What a model wrote before it answered, and when it began and ended, in
 * milliseconds after the message. */
export type Thought = { thought: string[]; from?: number; to?: number };

/** What it said of its own work so far, when the agent asked it to doubt it. */
export type Review = { review: string[] };

/** What it did before it said something: each thought, step and review in
 * its order. */
export type Work = { work: (Thought | Step | Review)[] };

/** What an agent said and did after a message, in the order it came. */
export type Answer = {
  n: number;
  parts: Part[];
  asked?: Said;
  end?: Said;
  /** What of it can be explained, by line. */
  explains?: Said[];
  /** What its owner may say next, as the model has it. */
  reply?: string;
  /** The line of a later answer that corrects something said up to here. */
  corrected?: number;
};

/** How a program is written: line by line, and in the end its checks and it. */
export type Written = { written: string[]; checks: string; program: string };

/** What the agent itself says of how it answered: in words, and `raw` as it
 * came if that says more. The model `failed` if its server knows nothing of
 * the message. */
export type Notice = { notice: string; raw?: string; failed: boolean };

/** What it said: `stopped`, if the agent gave it up and answered again. */
export type Text = { text: string[]; stopped?: boolean };

/** What it said before and was wrong, and what is right, if it says both. */
export type Correction = { correction: string; right?: string; n: number };

export type Part = Work | Text | Correction | Notice | { proposed: Said } | Written;

/** What the agent prints when a model gave no answer, or not all of it. */
const NOTICE =
  /^\[agent\] (?=the model failed: |stopped after |the answer reached |the answer repeated itself |the answer was too long )/;
/** What it prints after an answer that it gives up. */
const GIVEN_UP = /^\[agent\] the answer (repeated itself|was too long) /;

/** What the agent printed of an answer, in words. */
function notice(line: string): Notice {
  const said = line.replace(NOTICE, "");
  const why = said.replace(/^the model failed: /, "");
  if (why === said) return { notice: said, failed: false };
  const [, code, reason, body] = /^HTTP\/[\d.]+ (\d+) ?([^:]*):? ?(.*)$/.exec(why) ?? [];
  if (!code) return { notice: said, failed: true };
  // It may be cut anywhere, so it is not read as JSON.
  const [, quoted] = /"(?:message|error)" *: *"((?:[^"\\]|\\.)+)/.exec(body!) ?? [];
  let words = `${reason} (${code})`;
  try {
    if (quoted) words = JSON.parse(`"${quoted}"`);
  } catch {
    words = quoted!;
  }
  return { notice: `the model's server failed: ${words}`, raw: why, failed: true };
}

/** Whether a step ended in an error, as the agent's tools say it. */
export function failed(step: Step): boolean {
  return /^(error: |Traceback \()/.test(step.result[0] ?? "");
}

export type Block = { line: Said } | { answer: Answer };

/** The lines, those of each answer together. */
export function blocks(lines: Said[]): Block[] {
  const all: Block[] = [];
  let answer: Answer | null = null;
  let asked: Said | undefined;
  for (const line of lines) {
    if (["you", "unsent", "model", "end"].includes(line.kind)) {
      answer = null;
      if (line.kind === "you") asked = line;
      all.push({ line });
      continue;
    }
    if (line.kind === "stopped") {
      const part = answer?.parts.at(-1);
      const last = part && "work" in part ? part.work.at(-1) : undefined;
      if (last && "thought" in last) last.to = line.at_ms;
      if (answer) answer.end = line;
      answer = null;
      all.push({ line });
      continue;
    }
    // It waits for the end of an answer, wherever it was written.
    if (line.kind === "waiting") continue;
    if (!answer) {
      answer = { n: line.n, parts: [], asked };
      all.push({ answer });
    }
    const { parts } = answer;
    const last = parts.at(-1);
    const work = last && "work" in last ? last.work : [];
    const at = work.at(-1);
    if (at && "thought" in at && line.kind !== "thought") at.to = line.at_ms;
    const step = at && "tool" in at ? at : undefined;
    if (line.kind === "thought" || line.kind === "tool" || line.kind === "review") {
      if (at && "review" in at && line.kind === "review") {
        at.review.push(line.text);
        continue;
      }
      if (at && "thought" in at && line.kind === "thought") {
        at.thought.push(line.text);
        continue;
      }
      if (!at) parts.push({ work });
      if (line.kind === "tool") work.push({ tool: line.text, args: [], result: [] });
      else if (line.kind === "review") work.push({ review: [line.text] });
      else work.push({ thought: [line.text], from: line.at_ms });
    } else if (line.kind === "args") step?.args.push(line.text);
    else if (line.kind === "result") step?.result.push(line.text);
    else if (line.kind === "sheet") parts.push({ proposed: line });
    else if (["writing", "checks", "program"].includes(line.kind)) {
      // The agent that asked for it may say something meanwhile.
      let part = parts.find((p) => "written" in p);
      if (!part) parts.push((part = { written: [], checks: "", program: "" }));
      if (line.kind === "writing") part.written.push(line.text);
      else if (line.kind === "checks") part.checks = line.text;
      else part.program = line.text;
    } else if (line.kind === "correction") {
      const [, wrong, right] = /^(.*?) -> (.*)$/.exec(line.text) ?? [];
      parts.push({ correction: wrong ?? line.text, right, n: line.n });
      const before = all.findLast((b) => "answer" in b && b.answer !== answer);
      if (before && "answer" in before) before.answer.corrected ??= line.n;
    } else if (line.kind === "explain") {
      (answer.explains ??= []).push(line);
    } else if (line.kind === "reply") {
      answer.reply = line.text;
    } else if (line.kind === "text" && NOTICE.test(line.text)) {
      if (last && "text" in last && GIVEN_UP.test(line.text)) last.stopped = true;
      parts.push(notice(line.text));
    } else if (line.kind === "text") {
      if (last && "text" in last) last.text.push(line.text);
      else parts.push({ text: [line.text] });
    } else {
      answer.end = line;
      answer = null;
    }
  }
  return [...all, ...lines.filter((l) => l.kind === "waiting").map((line) => ({ line }))];
}

/** What the model suggests to say next: nothing once something was said, or
 * where a card waits, as a cell puts no consent in its owner's box. */
export function suggested(lines: Said[]): string | undefined {
  const all = blocks(lines);
  const last = all.at(-1);
  const waits = all.some(
    (b) =>
      "answer" in b &&
      b.answer.parts.some((p) => "proposed" in p && p.proposed.outside && !p.proposed.answer),
  );
  if (waits || !last || !("answer" in last) || last.answer.end?.kind !== "turn") return undefined;
  return last.answer.reply?.trim() || undefined;
}

/** What the last answer that ended said last, if it was not given up. */
export function last(lines: Said[]): string | undefined {
  const block = blocks(lines).findLast((b) => "answer" in b && b.answer.end?.kind === "turn");
  const said = block && "answer" in block && block.answer.parts.findLast((p) => "text" in p);
  return said && !said.stopped ? said.text.join("\n").trim() : undefined;
}

/** A time for people. */
export function time(ns: number): string {
  if (ns < 1e6) return `${Math.round(ns / 1e3)} µs`;
  if (ns < 1e9) return `${Math.round(ns / 1e6)} ms`;
  return `${(ns / 1e9).toFixed(1)} s`;
}
