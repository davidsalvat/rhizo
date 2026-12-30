// A task's conversation as the page shows it, from the lines the server
// sends.

import type { Said } from "./server.ts";

/** What was said in a task, by number. */
export class Talk {
  private said = new Map<number, Said>();
  /** What took the place of a message that waited, by the message's number. */
  private instead = new Map<number, number>();

  /** Takes a line, which may come twice, and in any order. */
  add(line: Said): void {
    if (this.instead.has(line.n)) return;
    if (line.was !== undefined) {
      const before = this.instead.get(line.was);
      if (before !== undefined && before > line.n) return;
      if (before !== undefined) this.said.delete(before);
      this.instead.set(line.was, line.n);
      this.said.delete(line.was);
    }
    this.said.set(line.n, line);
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

/** What an agent said and did after a message. */
export type Answer = { n: number; steps: Step[]; text: string[]; end?: Said };

export type Block = { line: Said } | { answer: Answer };

/** The lines, those of each answer together. */
export function blocks(lines: Said[]): Block[] {
  const all: Block[] = [];
  let answer: Answer | null = null;
  for (const line of lines) {
    if (line.kind === "you" || line.kind === "unsent" || line.kind === "end") {
      answer = null;
      all.push({ line });
      continue;
    }
    // It waits for the end of an answer, wherever it was written.
    if (line.kind === "waiting") continue;
    if (!answer) {
      answer = { n: line.n, steps: [], text: [] };
      all.push({ answer });
    }
    const step = answer.steps.at(-1);
    if (line.kind === "tool") answer.steps.push({ tool: line.text, args: [], result: [] });
    else if (line.kind === "args") step?.args.push(line.text);
    else if (line.kind === "result") step?.result.push(line.text);
    else if (line.kind === "text") answer.text.push(line.text);
    else {
      answer.end = line;
      answer = null;
    }
  }
  return [...all, ...lines.filter((l) => l.kind === "waiting").map((line) => ({ line }))];
}

/** A time for people. */
export function time(ns: number): string {
  if (ns < 1e6) return `${Math.round(ns / 1e3)} µs`;
  if (ns < 1e9) return `${Math.round(ns / 1e6)} ms`;
  return `${(ns / 1e9).toFixed(1)} s`;
}
