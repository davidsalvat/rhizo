import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { Formatted } from "./formatted.tsx";
import { MOST } from "./talk.ts";

/** The elements that `text` is shown as, without their classes. */
const shown = (text: string) =>
  renderToStaticMarkup(<Formatted text={text} />)
    .replaceAll(/ class="[^"]*"/g, "")
    .replace(/^<div>([^]*)<\/div>$/, "$1");

const p = (text: string) => `<p>${text}</p>`;
const li = (...of: string[]) => of.map((o) => `<li><div>${o}</div></li>`).join("");

test("a list with what is under each, as models write it", () => {
  const text = "1. **One:**\n   - a (1931)\n   - b\n\n2. **Two:**\n  - c\n\nMore?";
  const one = p("<strong>One:</strong>") + `<ul>${li(p("a (1931)"), p("b"))}</ul>`;
  const two = p("<strong>Two:</strong>") + `<ul>${li(p("c"))}</ul>`;
  expect(shown(text)).toBe(`<ol start="1">${li(one, two)}</ol>${p("More?")}`);
  expect(shown("3. c\n4. d")).toBe(`<ol start="3">${li(p("c"), p("d"))}</ol>`);
});

test("the other parts of a text", () => {
  expect(shown("# Title\nfirst\nsecond\n\n---\n> said\n> **so**")).toBe(
    `<h3>Title</h3>${p("first\nsecond")}<hr/><blockquote><div>${p("said\n<strong>so</strong>")}</div></blockquote>`,
  );
  expect(shown("Run:\n```sh\n# not a title\n\n  **ls**\n```\nthen")).toBe(
    `${p("Run:")}<pre># not a title\n\n  **ls**</pre>${p("then")}`,
  );
  // An answer that is still being written.
  expect(shown("```\nls")).toBe("<pre>ls</pre>");
  const cells = (tag: string, ...of: string[]) =>
    `<tr>${of.map((o) => `<${tag}>${o}</${tag}>`).join("")}</tr>`;
  expect(shown("a|b\n-|-\n1<br>2|<br/ >")).toContain("<td>1\n2</td><td>&lt;br/ &gt;</td>");
  expect(shown("| a | b |\n|---|:-:|\n| 1 | `2` | 3 |\nend")).toBe(
    `<div><table><thead>${cells("th", "a", "b")}</thead><tbody>${cells("td", "1", "<code>2</code>")}</tbody></table></div>${p("end")}`,
  );
});

test("the marks within a line", () => {
  for (const [text, out] of [
    ["**a** *b* __c__ _d_ ***e***", "strong a, em b, strong c, em d, strong(em e)"],
    ["**a *b* c**", "strong(a em b c)"],
    ["`**a**` and ``b ` c``", "code **a** and code b ` c"],
  ] as const) {
    const plain = shown(text)
      .replace(/^<p>|<\/p>$/g, "")
      .replaceAll(/<strong><em>(\w)<\/em><\/strong>/g, "strong(em $1)")
      .replaceAll(/<strong>a <em>b<\/em> c<\/strong>/g, "strong(a em b c)")
      .replaceAll(/<(\w+)>([^<]*)<\/\1>/g, "$1 $2");
    expect(plain).toBe(out.replaceAll(/(?<=\w), /g, " "));
  }
});

test("what is no mark stays as it was written", () => {
  for (const text of [
    "2 * 3 * 4",
    "snake_case_name and a_b_",
    "**not closed",
    "*a **b",
    "`one",
    "[a] (b) and a](b)",
    "[a](b c)",
    "1.5 and -2",
    "#tag",
    "a | b",
    "C:\\users",
  ])
    expect(shown(text)).toBe(p(text));
  expect(shown("\\*a\\* \\`b\\`")).toBe(p("*a* `b`"));
  // In a tag's place there is its text.
  expect(shown("<b>x</b> &lt;")).toBe(p("&lt;b&gt;x&lt;/b&gt; &amp;lt;"));
});

test("a link is its text and its address, which cannot be pressed", () => {
  const link = (text: string, to: string) => `<span>${text} <bdi dir="ltr">(${to})</bdi></span>`;
  expect(shown("[**a** b](https://x.example/?q=1)")).toBe(
    p(link("<strong>a</strong> b", "https://x.example/?q=1")),
  );
  expect(shown("[a](b) or *c* [d](e_f_g), *h*")).toBe(
    p(`${link("a", "b")} or <em>c</em> ${link("d", "e_f_g")}, <em>h</em>`),
  );
  expect(shown("![i](javascript:1)")).toBe(p(`!${link("i", "javascript:1")}`));
  expect(shown("https://x.example")).toBe(p("https://x.example"));
});

test("lists and quotes go eight deep, and then are text", () => {
  const depth = (html: string, tag: string) => html.split(`<${tag}`).length - 1;
  expect(depth(shown(`${">".repeat(5000)}a`), "blockquote")).toBe(9);
  const steps = Array.from({ length: 200 }, (_, i) => `${" ".repeat(i * 2)}- a`);
  expect(depth(shown(steps.join("\n")), "ul")).toBe(9);
  expect(depth(shown("- ".repeat(5000) + "a"), "ul")).toBe(9);
});

const units = ["*", "* ", "*a ", "a*", "**a", "_a_", "`", "`a``b```", "[", "](", "[a](", "[a](b"];
units.push(">", "> ", "|", "|\n", "|-|\n", "- ", "-\n", "- a\n\n", "  - a\n", "1. ", "#", "\\");
units.push(
  "```\n",
  "~~~a\n",
  " ",
  " \n",
  "\n",
  "(",
  "[a]",
  "***a** ",
  "a|b\n-|-\n",
  "-",
  "- a\n b\n",
);

/** The processor's time, not the clock's, to show `size` characters. */
function cost(unit: string, first: string, last: string, size: number): number {
  const text = first + unit.repeat(size / unit.length) + last;
  const from = process.cpuUsage();
  expect(shown(text).length).toBeGreaterThan(0);
  const { user, system } = process.cpuUsage(from);
  return user + system;
}

// Sixteen times the text takes some sixteen times as long, or up to forty when
// memory is collected in the long one alone. Anything that looked for a mark
// again from each other one would take 256, in every round.
test.each(units)("no text of the most the page keeps takes long: %j", (unit) => {
  for (const [first, last] of [
    ["", "a"],
    ["*[a](", ")*"],
    ["- a\n", "\n|a"],
  ] as const) {
    const size = MOST - 16;
    let least = Infinity;
    for (let round = 0; round < 5 && least > 64; round++) {
      const part = cost(unit, first, last, size / 16);
      least = Math.min(least, cost(unit, first, last, size) / part);
    }
    expect(least).toBeLessThan(64);
  }
});
