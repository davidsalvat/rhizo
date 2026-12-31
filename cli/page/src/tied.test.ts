import { expect, test } from "bun:test";
import { tied, tiesOf } from "./tied.ts";

const flow = (...names: string[]) => ({
  of: "mermaid",
  text: `flowchart LR\n${names.map((n, i) => `n${i}["${n}"]`).join(" --> ")}`,
});
const words = (text: string, ...names: string[]) =>
  tied(text, tiesOf([flow(...names)])!).filter((_, i) => i % 2);

test("a name is found as it is said, whole, and once", () => {
  expect(words("The agent asks. The Agent waits.", "Agent", "Disk")).toEqual(["agent"]);
  expect(words("Agents, reagent, agent_2, agente", "Agent", "Disk")).toEqual([]);
  expect(words("El Módulo pide al módulo de red.", "Módulo", "Módulo de red")).toEqual([
    "Módulo",
    "módulo de red",
  ]);
  expect(words("a local\nmodel", "Local model", "Disk")).toEqual(["local\nmodel"]);
  expect(words("It is (a+b)* here", "(a+b)*", "a.c")).toEqual(["(a+b)"]);
  expect(words("abc a.c", "a.c", "Disk")).toEqual(["a.c"]);
});

test("what is no name ties nothing", () => {
  expect(tiesOf([flow("no", "12345")])).toBeUndefined();
  expect(tiesOf([flow("x".repeat(41), "sí")])).toBeUndefined();
  expect(tiesOf([{ of: "mermaid", text: "pie\nabc" }])).toBeUndefined();
  expect(tiesOf([])).toBeUndefined();
});

test("each kind of drawing has its names", () => {
  const of = (of: string, text: unknown) => tiesOf([{ of, text: JSON.stringify(text) }])?.source;
  const figure = (type: string, items: unknown[]) => of("figure", { type, items });
  expect(figure("steps", [{ name: "First" }, { name: "Then" }])).toContain("first|then");
  expect(figure("parts", [{ name: "Kernel", items: ["Memory"] }])).toContain("kernel|memory");
  const moments = [{ rows: { Waiting: ["Ann"] } }, { rows: { Waiting: ["Bob"] } }];
  expect(figure("play", moments)).toContain("ann|bob");
  const series = ["Cold", "Warm"].map((name) => ({ name, y: [1, 2] }));
  expect(of("chart", { type: "bar", x: ["a", "b"], series })).toContain("cold|warm");
  const who = { of: "mermaid", text: "sequenceDiagram\nYou->>Agent: hello" };
  expect(tiesOf([who])!.source).toContain("agent|you");
});

test("no text is lost, whatever it and the names are", () => {
  let seed = 11;
  const next = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const any = (most: number) =>
    Array.from({ length: next(most) }, () => "abAB é_.*+()[]\\^$|-/`\n1😀"[next(24)]).join("");
  for (let i = 0; i < 2000; i++) {
    const items = Array.from({ length: 1 + next(12) }, () => ({ name: `ab${any(30)}` }));
    const text = JSON.stringify({ type: "steps", items });
    const ties = tiesOf([{ of: "figure", text }]);
    const said = `${any(60)} ${items.map((i) => i.name).join(any(3))}`;
    if (ties) expect(tied(said, ties).join("")).toBe(said);
  }
});
