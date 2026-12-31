import { expect, test } from "bun:test";
import { chart, over } from "./chart.ts";
import { figure } from "./figure.ts";
import { blocks } from "./marks.ts";
import { charted, worth } from "./worth.ts";

const kinds = (text: string) =>
  worth(blocks(text)).map((b) => (b.kind === "code" ? `code ${b.of}` : b.kind));
const HELLO = "Hola, ¿en qué puedo ayudarte hoy?";
const one = (more = "", name = "Saludo", text = HELLO) =>
  `{"type": "steps", "title": "Respuesta inicial", "items": [{"name": "${name}", "text": "${text}"${more}}]}`;
const fenced = (of: string, text: string) => `\`\`\`${of}\n${text}\n\`\`\``;

test("a greeting is not drawn again, whatever its block says that it is", () => {
  for (const of of ["figure", "json", "", "steps"])
    expect(
      kinds(`${HELLO}\n\nEstoy listo.\n\n### Respuesta inicial\n\n${fenced(of, one())}`),
    ).toEqual(["text", "text"]);
});

test("a joke is told once", () => {
  const [ask, end] = ["¿Qué le dice un tomate a otro?", "¡Toma el ketchup y sigue adelante!"];
  const steps = `{"type":"steps","title":"Chiste","items":[{"name":"Pregunta","text":"${ask}"},{"name":"Respuesta","text":"${end}"}]}`;
  const joke = `**¡Claro!**\n\n> ${ask}\n> “${end}”\n\n---\n\n**Slide: Chiste rápido**\n\n${fenced("json", steps)}`;
  expect(kinds(joke)).toEqual(["text", "quote"]);
  // What comes after it keeps its line.
  expect(kinds(`${joke}\n\n---\n\nOtro`)).toEqual(["text", "quote", "rule", "text"]);
});

test("a drawing of one thing is words if they are not said, and stays if it has more", () => {
  const [said] = worth(blocks(fenced("figure", one("", "Cache", "It holds the rows"))));
  expect(said).toMatchObject({ kind: "text", text: "**Cache**: It holds the rows" });
  expect(kinds(fenced("figure", one(', "result": "42"')))).toEqual(["code figure"]);
  // A heading with other words under it is theirs.
  expect(kinds(`# A\n\n${HELLO}\n\n${fenced("figure", one())}`)).toEqual(["heading", "text"]);
  expect(kinds(`# A\n\n${fenced("figure", one())}\n\nmore, ${HELLO}`)).toEqual(["heading", "text"]);
});

test("a long text that the answer quotes is not shown again as a drawing", () => {
  const long = "En un lugar de la Mancha, de cuyo nombre no quiero acordarme, ".repeat(5).trim();
  const steps = (last: string) =>
    fenced(
      "figure",
      `{"type":"steps","title":"Principio","items":[{"name":"Frase","text":"${long}"},{"name":"b","text":"${last}"}]}`,
    );
  const quote = `> **“${long}”**\n\nEs el comienzo.\n\n**Principio**\n\n`;
  expect(kinds(quote + steps("Es el comienzo"))).toEqual(["quote", "text"]);
  // Something new is in it.
  expect(kinds(quote + steps("Sigue el hidalgo")).at(-1)).toBe("code figure");
  expect(figure(steps("c").split("\n")[1]!)!.items).toHaveLength(2);
});

test("a drawing is known by what it is, and other JSON is code", () => {
  const bars = '{"type": "bar", "title": "a", "x": ["b"], "series": [{"name": "c", "y": [1]}]}';
  expect(kinds(fenced("json", bars))).toEqual(["code chart"]);
  expect(kinds(fenced("json", '{"type": "bar", "data": {"labels": []}}'))).toEqual(["code json"]);
  expect(kinds(fenced("json", '{"type": "object", "items": []}'))).toEqual(["code json"]);
  expect(kinds(fenced("js", `x = ${bars}`))).toEqual(["code js"]);
});

test("a drawing whose brackets are not all closed is read", () => {
  const steps = '{"type":"steps","items":[{"name":"a ]}","text":"b"},{"name":"c"}]}';
  const whole = figure(steps)!;
  expect(whole.items).toHaveLength(2);
  for (const less of [steps.slice(0, -1), steps.slice(0, -2), steps.slice(0, -3)])
    expect(figure(less)).toEqual(whole);
  expect(figure(steps.replace("}]}", "}}"))).toEqual(whole);
  expect(figure(steps.replace('"}]}', '",},]}'))).toEqual(whole);
  expect(chart('{"type":"bar","x":["a"],"series":[{"name":"b","y":[12')).toBeUndefined();
  // What ends within a text says less than was meant.
  expect(figure(steps.slice(0, -5))).toBeUndefined();
  expect(chart('{"type":"bar","x":["a"],"series":[{"name":"b","y":[1]}')).toMatchObject({
    x: ["a"],
  });
});

const YEARS = Array.from({ length: 12 }, (_, i) => 1923 + i * 5);
const PEOPLE = YEARS.map((_, i) => 1.9 + i / 2);
const rows = PEOPLE.map((v, i) => `| ${YEARS[i]} | ${v.toFixed(2)} |`).join("\n");
const TABLE = `| Año | Población |\n|---|---|\n${rows}`;

test("a chart written as other libraries have it is drawn", () => {
  const as = (of: object) =>
    chart(JSON.stringify({ type: "line", title: "a", x: "Año", y: "Población", ...of }));
  const pairs = YEARS.map((x, i) => [x, PEOPLE[i]!] as const);
  const points = pairs.map(([x, y]) => ({ x, y }));
  const want = { axes: ["Año", "Población"], x: YEARS.map(String), series: [{ y: PEOPLE }] };
  expect(as({ series: [{ name: "Mundo", data: pairs }] })).toMatchObject(want);
  expect(as({ series: [{ name: "Mundo", data: points }] })).toMatchObject(want);
  expect(as({ data: points })).toMatchObject(want);
  expect(as({ x: YEARS, y: PEOPLE })).toMatchObject({ x: want.x, series: want.series });
  // Of two that are not at the same places, what one has not is a gap.
  const two = as({
    series: [
      {
        data: [
          [1, 5],
          [3, 6],
        ],
      },
      { data: [[2, 7]] },
    ],
  });
  expect(two).toMatchObject({
    x: [1, 2, 3],
    series: [{ y: [5, null, 6] }, { y: [null, 7, null] }],
  });
  // Values with nothing that says where they are.
  expect(as({ series: [{ name: "Mundo", data: PEOPLE }] })).toBeUndefined();
});

test("a long table over time is one chart, and what draws it again takes its place", () => {
  const drawn = (text: string, going = false) =>
    worth(charted(blocks(text), going)).map((b) => (b.kind === "code" ? b.of : b.kind));
  expect(drawn(TABLE)).toEqual(["chart"]);
  expect(drawn(TABLE, true)).toEqual(["table"]);
  const series = `[{"name":"Mundo","data":${JSON.stringify(YEARS.map((x, i) => [x, PEOPLE[i]]))}}]`;
  const again = `{"type":"line","title":"Mundo","x":"Año","y":"Población","series":${series}}`;
  const both = `${TABLE}\n\nEs aproximado.\n\n${fenced("json", again)}`;
  const all = worth(charted(blocks(both), false));
  expect(all.map((b) => b.kind)).toEqual(["code", "text"]);
  expect(all[0]!.kind === "code" && chart(all[0]!.text)!.title).toBe("Mundo");
  expect(drawn(`${TABLE}\n\n${fenced("chart", '{"type":"line"}')}`)).toEqual(["chart"]);
  expect(drawn(`${TABLE}\n\n## Gráfica\n\n${fenced("json", again)}\n\n## Más\n\nb`)).toEqual([
    "chart",
    "heading",
    "text",
  ]);
  // Of other values, both stay.
  expect(drawn(`${TABLE}\n\n${fenced("json", again.replace("1.9", "1.8"))}`)).toEqual([
    "chart",
    "chart",
  ]);
  // Short, or of no time.
  expect(drawn(TABLE.split("\n").slice(0, 8).join("\n"))).toEqual(["table"]);
  expect(drawn(TABLE.replace("1928", "Ana"))).toEqual(["table"]);
});

test("the numbers of a table are read as they are meant, or not at all", () => {
  const read = (values: string[]) => {
    const body = YEARS.map((y, i) => [String(y), values[i % values.length]!]);
    const text = over([["Año", "v"], ...body]);
    return text && chart(text)!.series[0]!.y.slice(0, values.length);
  };
  expect(read(["1.90", "12.5"])).toEqual([1.9, 12.5]);
  expect(read(["1,90", "12,5"])).toEqual([1.9, 12.5]);
  expect(read(["1.234,5", "12,25"])).toEqual([1234.5, 12.25]);
  expect(read(["1,234.5", "12.25"])).toEqual([1234.5, 12.25]);
  expect(read(["1.234.567", "2.000.000"])).toEqual([1234567, 2000000]);
  expect(read(["**5 %**", "−3", "—"])).toEqual([5, -3, null]);
  expect(read(["0.125", "0.250"])).toEqual([0.125, 0.25]);
  // Two and a half, or two thousand five hundred.
  expect(read(["2.500", "7.800"])).toBeUndefined();
  expect(read(["5 to 6", "7"])).toBeUndefined();
});
