import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import { Formatted } from "./formatted.tsx";
import { MOST } from "./talk.ts";

const html = (text: string) => renderToStaticMarkup(<Formatted text={text} />);

/** `text` with each formula drawn in it as an element with its source. */
function sources(text: string): string {
  const [first, ...rest] = text.split(
    /<span class="(?=(?:inline-)?block [^"]*"><span class="katex)/,
  );
  const formula = (part: string) => {
    let deep = 1;
    const all = [...part.matchAll(/<(\/?)span/g)];
    const { index } = all.find((m) => !(deep += m[1] ? -1 : 1))!;
    const tag = part.startsWith("block") ? "display" : "formula";
    const tex = /<annotation[^>]*>([^<]*)</.exec(part.slice(0, index))![1];
    return `<${tag}>${tex}</${tag}>${part.slice(index + "</span>".length)}`;
  };
  return first + rest.map(formula).join("");
}

/** What is drawn of a formula, without its source. */
const drawn = (text: string) => html(text).replaceAll(/<annotation[^]*?<\/annotation>/g, "");

/** The elements that `text` is shown as, without their classes. */
const shown = (text: string) =>
  sources(html(text))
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
  // A picture of the task is its words where nothing shows pictures, and one
  // of another place is a link.
  expect(shown("a ![**the** plot](/out/a.png)!")).toBe(p(`a ${link("the plot", "/out/a.png")}!`));
  for (const to of [
    "https://x.example/a.png",
    "//x.example/a",
    "/\\x.example/a",
    "data:image/png,a",
  ])
    expect(shown(`![i](${to})`)).toBe(p(`!${link("i", to)}`));
  expect(shown("\\![a](b) ![c] d")).toBe(p(`!${link("a", "b")} ![c] d`));
  expect(shown("https://x.example")).toBe(p("https://x.example"));
});

test("lists and quotes go eight deep, and then are text", () => {
  const depth = (html: string, tag: string) => html.split(`<${tag}`).length - 1;
  expect(depth(shown(`${">".repeat(5000)}a`), "blockquote")).toBe(9);
  const steps = Array.from({ length: 200 }, (_, i) => `${" ".repeat(i * 2)}- a`);
  expect(depth(shown(steps.join("\n")), "ul")).toBe(9);
  expect(depth(shown("- ".repeat(5000) + "a"), "ul")).toBe(9);
});

test("formulas between their marks, and nothing else", () => {
  const x = "<formula>x</formula>";
  const lines = "<display>x</display>";
  for (const [text, out] of [
    ["\\(x\\), $x$; ($x$)", `${x}, ${x}; (${x})`],
    ["**$x$** and _\\(x\\)_", `<strong>${x}</strong> and <em>${x}</em>`],
    ["so \\[x\\] and $$x$$ end", `so ${lines} and ${lines} end`],
    ["`$x$` \\$x$ $x", "<code>$x$</code> $x$ $x"],
  ] as const)
    expect(shown(text)).toBe(p(out));
  for (const text of ["\\[x\\]", "$$\nx\n$$", "  \\[\n  x\n  \\]", "$$x$$"]) {
    expect(shown(text)).toBe(lines);
    expect(shown(`a\n${text}\nb`)).toBe(p("a") + lines + p("b"));
    expect(shown(`- a\n${text.replaceAll(/^/gm, "  ")}`)).toBe(`<ul>${li(p("a") + lines)}</ul>`);
  }
  const whole = drawn("\\[\\begin{aligned}a&=\\frac{1}{2}\\\\[4pt]\n- b&=c\\end{aligned}\\].");
  expect(whole).toContain("<mfrac><mn>1</mn><mn>2</mn></mfrac>");
  expect(whole).not.toContain("begin");
  // Those that models write most.
  for (const tex of [
    "\\begin{pmatrix}1&2\\\\3&4\\end{pmatrix}",
    "\\begin{cases}x&\\text{if }x\\ge0\\\\-x&\\text{if not}\\end{cases}",
    "\\begin{array}{l|r}a&b\\\\\\hline c&d\\end{array}",
    "\\begin{align}a&=b\\\\c&=d\\end{align}",
    "\\sum_{i=1}^n\\int_0^\\infty\\!e^{-x}\\,dx\\tag{1}",
    "\\vec a\\hat b\\overline{AB}\\underbrace{a+b}_n\\xrightarrow{f}\\widehat{ABC}",
    "\\boxed{x}\\cancel{y}\\binom nk\\sqrt[3]{x}\\left(\\frac ab\\right)\\bigl|\\not=",
    "\\mathbb R\\mathcal L\\mathbf v\\mathrm d\\boldsymbol\\alpha\\operatorname{argmax}_x\\lim_{x\\to0}",
    "a\\equiv b\\pmod n\\implies\\dots\\quad\\therefore\\color{red}{x}",
  ])
    expect(shown(`$$\n${tex}\n$$`)).toStartWith("<display>");
});

test("money is no formula", () => {
  for (const text of [
    "$5 and $10",
    "$5-$10, $5, or 10$ more",
    "between $1,000 and $2,000$",
    "US$ or A$ and 5$ to 10$",
    "$HOME/$USER and $PATH",
    "cost in $: a, b in $",
    "$ x $",
    "$1.5M$ to",
  ])
    expect(shown(text)).toBe(p(text));
  for (const text of ["$n$", "$0$", "$10^6$ dollars", "$2\\pi r$", "$-x$"])
    expect(shown(text)).toContain("<formula>");
});

test("a formula that is not whole, or cannot be read, is as it was written", () => {
  for (const text of [
    "\\[x + ",
    "\\(x",
    "$$\nx",
    "$x",
    "\\[\nx\n\\)",
    "$\\frac{1$",
    "$\\nothing{x}$",
    `$\\sqrt${"{".repeat(3900)}$`,
    `$${"\\sqrt{".repeat(300)}x${"}".repeat(300)}$`,
    `$${"x".repeat(5000)}$`,
  ])
    expect(shown(text).replaceAll(/<\/?span>/g, "")).toBe(p(text));
});

test("a formula that comes in pieces is drawn once, and stays", () => {
  const text =
    "So $x_1 + y$, and \\(\\frac{1}{2}\\).\n\n$$\n\\begin{cases}a & b \\\\\nc\\end{cases}\n$$\n\n" +
    "- It is \\[\\sqrt{2}\\] and $$z$$ for $n$.\n";
  let last = 0;
  for (let end = 1; end <= text.length; end++) {
    const now = html(text.slice(0, end)).split('class="katex"').length - 1;
    expect(now).toBeGreaterThanOrEqual(last);
    last = now;
  }
  expect(last).toBe(6);
});

test("nothing of a formula leads, loads or defines", () => {
  for (const tex of [
    "\\href{javascript:alert(1)}{x}",
    "\\url{https://x.example}",
    "\\includegraphics{https://x.example/a.png}",
    "\\htmlClass{a}{x}",
    "\\htmlId{a}{x}",
    "\\htmlStyle{position:fixed}{x}",
    "\\htmlData{a=b}{x}",
    "\\class{a}{x}",
    "\\id{a}{x}",
    "\\style{color:red}{x}",
    "\\data{a=b}{x}",
    "\\label{a}\\ref{a}",
    "\\def\\a{\\a\\a}\\a",
    "\\newcommand\\a{x}\\a",
    "\\let\\a=x\\a",
    "\\gdef\\a{x}",
    '\\char"202E x',
    "\\text{a\u202eb}",
  ])
    expect(shown(`$${tex}$`)).toBe(p(`<span>$${tex.replaceAll('"', "&quot;")}$</span>`));
  // Text in it is text, and colours are the page's.
  const image = drawn("$\\text{<img src=x onerror=1>}$");
  expect(image).toContain("&lt;img");
  expect(image).not.toContain("<img");
  for (const tex of ["\\color{white}x", "\\colorbox{white}{x}", "\\fcolorbox{white}{white}{x}"]) {
    expect(shown(`$${tex}$`)).toStartWith("<p><formula>");
    expect(drawn(`$${tex}$`)).not.toMatch(/white[^s]/);
  }
});

test("a text with more formulas than a browser draws at once has them as written", () => {
  const some = "Then $x_1$ and\n\n\\[\ny\n\\]\n\n";
  expect(html(some.repeat(500))).toContain("katex");
  expect(html(some.repeat(5000))).not.toContain("katex");
  // A price takes the rest of its line and no more.
  const price = `It costs $5.${" More words.".repeat(20)}\nAnd other words.\n`;
  expect(html(`${price.repeat(100)}$x$`)).toContain("katex");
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
  "$",
  "$$",
  "$$\n",
  "$x$ ",
  "$x ",
  "\\(",
  "\\(x\\)",
  "\\[\n",
  "\\[x\\]\n",
  `${"\\[\n".repeat(1300)}\\]\n`,
  `$$${"{".repeat(3000)}$$ `,
  `$$${"\\frac{".repeat(500)}$$ `,
  `$$${"a_{".repeat(20)}${"b+".repeat(1500)}b${"}".repeat(20)}$$ `,
  `$$\\begin{matrix}${"&".repeat(3000)}\\end{matrix}$$ `,
);

/** The processor's time, not the clock's, to show `size` characters. */
function cost(unit: string, first: string, last: string, size: number): number {
  const text = first + unit.repeat(size / unit.length) + last;
  const from = process.cpuUsage();
  expect(html(text).length).toBeGreaterThan(0);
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
