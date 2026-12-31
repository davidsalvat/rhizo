import { expect, test } from "bun:test";
import { Glob } from "bun";

const COLOURS = "bg panel hover line edge text muted accent on-accent danger".split(" ");
/** Those of the series of a chart, which are never those of a text. */
const CHART = [1, 2, 3, 4, 5, 6, 7].map((i) => `chart-${i}`);
const css = await Bun.file(`${import.meta.dir}/page.css`).text();

/** Each colour, light and dark, as red, green and blue from 0 to 1. */
const values = new Map(
  [...css.matchAll(/--color-([\w-]+): light-dark\(#(\w{6}), #(\w{6})\)/g)].map((m) => [
    m[1]!,
    [m[2]!, m[3]!].map((hex) => [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)),
  ]),
);

/** WCAG 2's contrast of two colours. */
function contrast(a: number[], b: number[]): number {
  const light = (c: number[]) => {
    const [r, g, b] = c.map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r! + 0.7152 * g! + 0.0722 * b! + 0.05;
  };
  const [x, y] = [light(a), light(b)];
  return Math.max(x, y) / Math.min(x, y);
}

test("the page has ten colours, and seven for charts", () => {
  expect([...values.keys()]).toEqual([...COLOURS, ...CHART]);
});

test("text can be read on every ground", () => {
  const grounds = ["bg", "panel", "hover"];
  const texts = ["text", "muted", "accent", "danger"].flatMap((t) => grounds.map((g) => [t, g]));
  for (const [text, ground] of [...texts, ["on-accent", "accent"]])
    for (const mode of [0, 1])
      expect(contrast(values.get(text!)![mode]!, values.get(ground!)![mode]!)).toBeGreaterThan(4.5);
});

test("only marks have the colours of a chart", async () => {
  const text = await Bun.file(`${import.meta.dir}/chart.tsx`).text();
  const used = [...text.matchAll(/(\w+)-chart-\d/g)].map((m) => m[1]!);
  expect([...new Set(used)].toSorted()).toEqual(["bg", "fill", "stroke"]);
});

/** What names a colour that is not one of the ten. */
const OTHER = new RegExp(
  [
    String.raw`#[0-9a-f]{3,8}\b`,
    String.raw`\b(rgb|hsl|hwb|lab|lch|oklab|oklch|color|color-mix|light-dark)a?\(`,
    String.raw`(['"-]|:\s*)(red|orange|amber|yellow|lime|green|emerald|teal|cyan|sky|blue|indigo|violet` +
      "|purple|fuchsia|pink|rose|slate|gray|grey|zinc|neutral|stone|taupe|mauve|mist|olive" +
      String.raw`|white|black)(-\d+)?(?=['"\s/;]|$)`,
    // Nor a part of one, whose contrast nobody measured.
    String.raw`\bopacity-\d|-(${COLOURS.join("|")})\/\d+`,
  ].join("|"),
  "gi",
);

test("no other colour is in the page", async () => {
  expect(
    "text-red-500 #fff 'white' bg-black/50 text-muted/50 opacity-50".match(OTHER),
  ).toHaveLength(6);
  const files = [...new Glob("**/*.{ts,tsx,css}").scanSync(import.meta.dir)];
  expect(files.length).toBeGreaterThan(3);
  for (const file of files.filter((f) => !f.endsWith(".test.ts"))) {
    let text = await Bun.file(`${import.meta.dir}/${file}`).text();
    if (file === "page.css") text = text.replace(/@theme static \{[^}]*\}/, "");
    expect({ file, colours: text.match(OTHER) }).toEqual({ file, colours: null });
  }
});
