// The whole page in a real browser, with the pretend server (task 3.3 of
// `add-web-chat`).

import { afterAll, beforeAll, expect, test } from "bun:test";
import {
  type Browser,
  type BrowserContextOptions,
  chromium,
  type Locator,
  type Page,
} from "playwright";
import type { Said } from "../src/server.ts";
import { file, model, Pretend, recording } from "./serve.ts";

let browser: Browser;
beforeAll(async () => {
  browser = await chromium.launch();
});
afterAll(() => browser.close());

/** A page that entered, on a server that has played recording `name`. */
async function open(name: string, options?: BrowserContextOptions) {
  const pretend = new Pretend();
  pretend.slow = 0;
  await pretend.play((await recording(name)).map((step) => ({ ...step, after: 0 })));
  const site = pretend.serve(0);
  const context = await browser.newContext(options);
  const page = await context.newPage();
  page.setDefaultTimeout(4000);
  const errors: string[] = [];
  page.on("pageerror", (e) => errors.push(e.message));
  await page.goto(`${site.url}#pretend`);
  await page.getByRole("button", { name: "New task" }).waitFor();
  return {
    pretend,
    page,
    context,
    url: site.url.href,
    async [Symbol.asyncDispose]() {
      await context.close();
      await site.stop(true);
      expect(errors).toEqual([]);
    },
  };
}

const box = (page: Page) => page.getByRole("textbox", { name: "Message" });
const row = (page: Page, name: string | RegExp) =>
  page.getByRole("navigation").getByRole("button", { name });
const log = (page: Page) => page.getByRole("log");

async function send(page: Page, text: string) {
  await box(page).fill(text);
  await box(page).press("Enter");
}

test("a conversation shows what was said and done", async () => {
  await using at = await open("conversation");
  const { page } = at;
  expect(new URL(page.url()).hash).toBe("");
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const step = log(page).getByText("wrote 61 bytes");
  expect(await step.isVisible()).toBe(false);
  await log(page).getByText("Worked 3.5 s · 1 step").click();
  await step.waitFor();
  await log(page).getByText("model 2 ms · rhizo 3.5 s").waitFor();
  await log(page).getByText("Not sent: not running: the cell is suspended.").waitFor();
  await log(page).getByRole("button", { name: "Send again" }).click();
  await log(page).getByText("This is a pretend answer").waitFor();
});

test("a new task is a box, and its answer comes", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByText("What should we do?").waitFor();
  await send(page, "Look at\nthe docs");
  await log(page).getByText("This is a pretend answer").waitFor();
  expect(await log(page).getByText("the docs").count()).toBe(1);
  expect(await box(page).inputValue()).toBe("");
});

test("what is written while a task begins is for that task", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page.getByText("What should we do?").waitFor();
  const tasks = await page.getByRole("navigation").getByRole("listitem").count();
  const begins = Promise.withResolvers<void>();
  pretend.begins = begins.promise;
  await send(page, "Look at the docs");
  await page.keyboard.type("And the tests");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Then the");
  // Both show before the server has a task.
  await log(page).getByText("Look at the docs").waitFor();
  await log(page).getByText("And the tests").waitFor();
  await log(page).getByText("Starting").waitFor();
  begins.resolve();
  // Once, when its number is known.
  await expect.poll(() => log(page).getByText("And the tests").count()).toBe(1);
  // The box is still the one that is typed in.
  await page.keyboard.type(" code");
  expect(await box(page).inputValue()).toBe("Then the code");
  await log(page).getByText("This is a pretend answer").nth(1).waitFor();
  expect(await log(page).innerText()).toMatch(/^[^]*Look at the docs[^]*And the tests[^]*$/);
  expect(await page.getByRole("navigation").getByRole("listitem").count()).toBe(tasks + 1);
});

test("another task can be opened while one begins", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page.getByText("What should we do?").waitFor();
  const begins = Promise.withResolvers<void>();
  pretend.begins = begins.promise;
  await send(page, "Look at the docs");
  await send(page, "And the tests");
  await box(page).fill("Then the code");
  // A new one is empty, and so is what is written in it.
  await page.getByRole("button", { name: "New task" }).click();
  await page.getByText("What should we do?").waitFor();
  expect(await page.getByText("Look at the docs").count()).toBe(0);
  expect(await box(page).inputValue()).toBe("");
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  await box(page).fill("half a mess");
  begins.resolve();
  await row(page, /Look at the docs.*, new answer/).waitFor();
  expect(await log(page).getByText("Ten of ten pass.").count()).toBe(1);
  expect(await box(page).inputValue()).toBe("half a mess");
  await row(page, "Look at the docs").click();
  await log(page).getByText("This is a pretend answer").nth(1).waitFor();
  expect(await log(page).innerText()).toMatch(/^[^]*Look at the docs[^]*And the tests[^]*$/);
  expect(await box(page).inputValue()).toBe("Then the code");
});

test("what is refused once a task has begun says so in it", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page.getByText("What should we do?").waitFor();
  const begins = Promise.withResolvers<void>();
  pretend.begins = begins.promise;
  await send(page, "Look at the docs");
  await send(page, "And the tests");
  await page.route("**/do", (route) => route.abort());
  begins.resolve();
  await log(page).getByText("Not sent: it may not have arrived.").waitFor();
  expect(await log(page).getByText("And the tests").count()).toBe(1);
  await page.unroute("**/do");
  await log(page).getByRole("button", { name: "Send again" }).click();
  await log(page).getByText("This is a pretend answer").nth(1).waitFor();
});

test("what is written while a task fails to begin stays in the box", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page.getByText("What should we do?").waitFor();
  const begins = Promise.withResolvers<void>();
  pretend.begins = begins.promise;
  await send(page, "Look at the docs");
  await page.keyboard.type("And the tests");
  await page.keyboard.press("Enter");
  await page.keyboard.type("And the build");
  await page.keyboard.press("Enter");
  await page.keyboard.type("Then the code");
  begins.reject(new Error("no room"));
  await page.getByText("Not sent: it may").waitFor();
  await expect
    .poll(() => box(page).inputValue())
    .toBe("And the tests\nAnd the build\nThen the code");
});

test("thinking opens while it comes, and stays open", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  pretend.slow = 60_000;
  await send(page, "How long?");
  await log(page).getByText("How long?").waitFor();
  const says = (n: number, kind: Said["kind"], text: string, at_ms?: number) =>
    pretend.tell({ said: { task: 1, n: 1000 + n, kind, text, at_ms } });
  const more = (n: number, at: number, text: string) =>
    pretend.tell({ more: { task: 1, n: 1000 + n, at, text } });
  says(1, "thought", "The user", 0);
  const thinking = log(page).getByText(/^Thinking \d+ s$/);
  await thinking.waitFor();
  expect(await log(page).getByText("The user").count()).toBe(0);
  await thinking.click();
  await log(page).getByText("The user").waitFor();
  await log(page).getByText("It may be wrong, and it is not the answer.").waitFor();
  // What it holds is text, whatever it looks like.
  more(1, 8, " asks **how** <b>long</b>.");
  await log(page).getByText("The user asks **how** <b>long</b>.").waitFor();
  says(2, "text", "It takes **ten", 12_300);
  await log(page).getByText("Thought for 12.3 s").first().waitFor();
  await log(page).getByText("It takes **ten").waitFor();
  more(2, 14, " minutes**.");
  await log(page).getByText("ten minutes", { exact: true }).waitFor();
  expect(await log(page).getByText("The user asks").isVisible()).toBe(true);
  // The agent goes on in the order it says.
  says(3, "tool", "list_dir");
  says(4, "thought", "Done.", 13_000);
  says(5, "text", "[agent] the model failed: the answer was cut", 14_000);
  says(6, "turn", "");
  await log(page).getByText("The model failed: the answer was cut.").waitFor();
  const order = ["Thought for 12.3 s", "It takes", "1 step", "The model failed"];
  const text = await log(page).innerText();
  const found = order.map((t) => text.lastIndexOf(t));
  expect(found).toEqual(found.toSorted((a, b) => a - b));
  expect(found).not.toContain(-1);
});

test("eight rounds of an agent are one line", async () => {
  await using at = await open("eight-rounds");
  const { page, pretend } = at;
  await row(page, "How many primes").click();
  await log(page).getByText("78,498").waitFor();
  const line = log(page).getByText("8 steps · 1 failed");
  expect(await log(page).locator("summary").count()).toBe(2);
  expect(await line.innerText()).toMatch(/^Worked .+ s · 8 steps · 1 failed$/);
  expect(await log(page).getByText("A sieve will do.").count()).toBe(0);
  await line.click();
  await log(page).getByRole("listitem").nth(15).waitFor();
  // One reads from there on, however many there are.
  const top = async (of: Locator) => (await of.boundingBox())!.y;
  // Moved by whole pixels, it may be off by less than one.
  expect(await top(line)).toBeGreaterThan((await top(log(page))) - 1);
  // What it thought and did, in its order, and which one failed.
  const text = await log(page).getByRole("listitem").allInnerTexts();
  expect(text.length).toBe(16);
  expect(text[0]).toMatch(/^Thought for .+\n*A sieve will do\.\nFirst what is there\.$/);
  expect(text[1]).toMatch(/^Looked in a directory\n+\/\n+Result\n+notes\.txt$/);
  expect(text.filter((t) => t.includes("failed")).length).toBe(1);
  expect(text[5]).toMatch(/^JavaScript · failed\n[^]*Error\n+error: ReferenceError/);
  await line.click();
  // The agent's own word on it is no part of the answer.
  const notice = log(page).getByRole("note");
  expect(await notice.innerText()).toContain("The answer reached the model's limit.");
  expect(await log(page).innerText()).not.toContain("[agent]");

  // While it works, the line says what it does now.
  pretend.slow = 60_000;
  await send(page, "And now?");
  await log(page).getByText("And now?").waitFor();
  const says = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 1, n: 1000 + n, kind, text } });
  says(1, "tool", "run_js");
  says(2, "args", "1 + 1");
  await log(page)
    .getByText(/^Running JavaScript \d+ s · 1 step$/)
    .waitFor();
  says(3, "result", "2");
  await log(page)
    .getByText(/^Thinking \d+ s · 1 step$/)
    .waitFor();
  says(4, "tool", "add");
  await log(page)
    .getByText(/^Using add \d+ s · 2 steps$/)
    .waitFor();
  expect(await log(page).locator("summary").count()).toBe(3);

  // It is asked to doubt its own work, and that is told apart.
  says(5, "review", "It guessed a file's name.");
  const reviewing = log(page).getByText(/^Reviewing its work \d+ s · 2 steps$/);
  await reviewing.waitFor();
  await reviewing.click();
  says(6, "review", "Look at <b>what is there</b>.");
  says(7, "thought", "So I look.");
  const review = log(page).getByRole("listitem").filter({ hasText: "Review of its own work" });
  await review.getByText("Look at <b>what is there</b>.").waitFor();
  expect(await review.innerText()).toContain("It guessed a file's name.");
  expect(await review.innerText()).not.toContain("So I look.");
  await log(page)
    .getByText(/^Thinking \d+ s · 2 steps$/)
    .waitFor();
});

test("a model that failed is said in words, and is asked again", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const says = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 1, n: 1000 + n, kind, text } });
  says(1, "you", "Why is that?");
  says(2, "thought", "Try:\n```\nlet x = 1;\n```\n**so**");
  const raw = 'HTTP/1.1 502 Bad Gateway: {"error":{"message":"no answer in time"}}';
  says(3, "text", `[agent] the model failed: ${raw}`);
  says(4, "turn", "");
  const notice = log(page).getByRole("note");
  await notice.getByText("The model's server failed: no answer in time.").waitFor();
  expect(await notice.getByText(raw).isVisible()).toBe(false);
  await notice.getByText("What it said").click();
  await notice.getByText(raw).waitFor();
  // The code of a thought is code; its marks stay as they are.
  await log(page)
    .getByText(/^Worked/)
    .last()
    .click();
  expect(await log(page).locator("li pre").innerText()).toBe("let x = 1;");
  await log(page).getByText("**so**").waitFor();
  await notice.getByRole("button", { name: "Send again" }).click();
  await expect.poll(() => log(page).getByText("Why is that?").count()).toBe(2);
});

test("a step's long lines are seen whole", async () => {
  await using at = await open("conversation", { viewport: { width: 320, height: 700 } });
  const { page, pretend } = at;
  await page.getByRole("button", { name: "Tasks" }).click();
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const says = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 1, n: 1000 + n, kind, text } });
  says(1, "tool", "run_js");
  says(2, "args", `f(${"x".repeat(500)})`);
  says(3, "result", "error: " + "long ".repeat(100));
  says(4, "turn", "");
  await log(page)
    .getByText(/1 failed$/)
    .click();
  const all = log(page).locator("li pre");
  await all.nth(1).waitFor();
  for (const pre of await all.all())
    expect(await pre.evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
});

test("a formula is drawn once it has ended", async () => {
  await using at = await open("conversation", { viewport: { width: 320, height: 700 } });
  const { page, pretend } = at;
  await page.getByRole("button", { name: "Tasks" }).click();
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const text = (text: string) => pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const begun = "The sum is \\(\\frac{1}{2";
  text(begun);
  await log(page).getByText(begun).waitFor();
  text(`${begun}}\\).`);
  const formula = log(page).locator("math");
  await formula.waitFor();
  expect(await log(page).getByText(begun).count()).toBe(0);
  // Drawn as a fraction: one number over the other, in its own letters.
  const drawn = log(page).locator("[aria-hidden=true]");
  const top = async (text: string) => (await drawn.getByText(text).boundingBox())!.y;
  expect(await top("1")).toBeLessThan(await top("2"));
  const loaded = () => page.evaluate(() => document.fonts.check("1em KaTeX_Main"));
  await expect.poll(loaded).toBe(true);
  // A wide one moves by itself, and nothing else is wider for it.
  const wide = Array.from({ length: 40 }, (_, i) => `x_{${i}}`).join(" + ");
  pretend.tell({ said: { task: 1, n: 1002, kind: "text", text: `\\[${wide}\\]` } });
  const all = log(page).locator("math[display=block]");
  await all.waitFor();
  const view = await all.evaluate((e) => {
    const { scrollWidth, clientWidth } = e.closest(".block")!;
    return scrollWidth > clientWidth;
  });
  expect(view).toBe(true);
  text(`${begun}}\\). Within a line, $${wide}$ too.`);
  await expect.poll(() => log(page).locator("math:not([display])").count()).toBe(2);
  expect(await log(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
  // One that goes back draws nothing over the words before it.
  pretend.tell({
    said: { task: 1, n: 1003, kind: "text", text: "- before $\\hspace{-9em}\\rule{9em}{1em}x$" },
  });
  const line = log(page).locator("li").last();
  await line.locator(".katex-rule").waitFor();
  const over = await line.evaluate((e) => {
    const { left, top } = e.getBoundingClientRect();
    return document.elementFromPoint(left + 20, top + 12)!.className;
  });
  expect(over).not.toContain("katex");
  // A very large one is as large as the page lets it, and moves by itself.
  pretend.tell({ said: { task: 1, n: 1004, kind: "text", text: "\n$\\rule{900em}{900em}$" } });
  const large = log(page).locator(".katex-rule").last();
  await expect.poll(async () => (await large.boundingBox())!.height).toBeGreaterThan(300);
  expect((await large.boundingBox())!.height).toBeLessThan(1000);
  expect(await log(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
});

test("a press on a chart tells more, and it is saved", async () => {
  await using at = await open("conversation", { acceptDownloads: true });
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const x = Array.from({ length: 24 }, (_, i) => `${i} h`);
  const chart = {
    type: "line",
    title: "Visits",
    axes: ["Hour", "People"],
    look: "6 h",
    notes: { "6 h": "The letter of the morning" },
    x,
    series: [{ name: "", y: x.map((_, i) => 100 + i) }],
  };
  const text = `\n\`\`\`chart\n${JSON.stringify(chart)}\n\`\`\``;
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const plot = log(page).getByRole("img", { name: "Visits" });
  await plot.waitFor();
  await log(page).getByText("People", { exact: true }).waitFor();
  const detail = log(page).getByRole("region", { name: "Detail" });
  // A few bars take a line of text each.
  const few = {
    type: "bar",
    title: "Pages",
    x: ["Home", "Prices", "Blog", "Help"],
    series: [{ y: [420, 610, 180, 95] }],
  };
  const bars = `\n\`\`\`chart\n${JSON.stringify(few)}\n\`\`\``;
  pretend.tell({ said: { task: 1, n: 1002, kind: "text", text: bars } });
  const low = log(page).getByRole("img", { name: "Pages" });
  await low.waitFor();
  expect((await low.boundingBox())!.height).toBeLessThan(115);
  await low.getByText("610").waitFor();
  expect(await detail.count()).toBe(0);
  // By the keyboard, and again to close it.
  for (let i = 0; i < 7; i++) await plot.press("ArrowRight");
  await plot.press("Enter");
  await detail.getByText("The letter of the morning").waitFor();
  await detail.getByText("0.95 % more than the one before · number 18 of 24").waitFor();
  await plot.press("Enter");
  await detail.waitFor({ state: "detached" });
  // By the pointer.
  const { width } = (await plot.boundingBox())!;
  await plot.click({ position: { x: width - 12, y: 60 } });
  await detail.getByText("the highest of 24").waitFor();
  await detail.getByRole("button", { name: "Close" }).click();
  await detail.waitFor({ state: "detached" });
  const save = async (name: string) => {
    const [file] = await Promise.all([
      page.waitForEvent("download"),
      log(page).getByRole("button", { name }).first().click(),
    ]);
    return [file.suggestedFilename(), await Bun.file(await file.path()).bytes()] as const;
  };
  const [values, csv] = await save("CSV");
  expect(values).toBe("Visits.csv");
  expect(new TextDecoder().decode(csv)).toStartWith("Hour,People\r\n0 h,100\r\n1 h,101\r\n");
  const [picture, png] = await save("PNG");
  expect(picture).toBe("Visits.png");
  expect([...png.slice(1, 4)]).toEqual([80, 78, 71]);
  await Bun.write(process.env.SHOTS ? `${process.env.SHOTS}/saved.png` : "/dev/null", png);
});

test("mixed and stacked charts and a heat map say their values", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const say = (n: number, of: object) => {
    const text = `\n\`\`\`chart\n${JSON.stringify({ x: ["Mon", "Tue", "Wed"], ...of })}\n\`\`\``;
    pretend.tell({ said: { task: 1, n, kind: "text", text } });
  };
  const two = [
    { name: "This week", y: [10, 20, 30] },
    { name: "The last", y: [1, 2, 3] },
  ];
  say(1001, { type: "bar", title: "Both", series: [two[0], { ...two[1], type: "line" }] });
  const both = log(page).getByRole("img", { name: "Both" });
  await both.waitFor();
  // Three bars, and one line over them.
  expect(await both.locator("path.fill-none").count()).toBe(1);
  expect(await both.locator("path:not(.fill-none)").count()).toBe(3);

  say(1002, { type: "line", stack: true, title: "Parts", series: two });
  const parts = log(page).getByRole("img", { name: "Parts" });
  await parts.press("ArrowLeft");
  await log(page).getByText("33 in all").waitFor();
  await parts.press("Escape");

  say(1003, { type: "heat", title: "When", unit: "people", series: two });
  const map = log(page).getByRole("img", { name: "When" });
  await map.waitFor();
  expect(await map.locator("rect").count()).toBe(6);
  for (const key of ["ArrowRight", "ArrowRight", "ArrowDown"]) await map.press(key);
  await log(page).getByText("The last · Tue").waitFor();
  await log(page).getByText("2 people").waitFor();
  const { width } = (await map.boundingBox())!;
  await map.hover({ position: { x: width - 5, y: 5 } });
  await log(page).getByText("This week · Wed").waitFor();
});

test("a chart is drawn, and its values are read in three ways", async () => {
  await using at = await open("conversation", {
    viewport: { width: 390, height: 800 },
    hasTouch: true,
  });
  const { page, pretend } = at;
  await page.getByRole("button", { name: "Tasks" }).click();
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const x = Array.from({ length: 40 }, (_, i) => `The month with number ${i}`);
  const y = x.map((_, i) => i * 100);
  const chart = (type: string) =>
    JSON.stringify({
      type,
      title: `A ${type}`,
      unit: "ms",
      x,
      series: [
        { name: "One", y },
        { name: "<b>Two</b>", y },
      ],
    });
  const text = (n: number, text: string) =>
    pretend.tell({ said: { task: 1, n, kind: "text", text } });
  for (const [i, type] of ["bar", "line", "point"].entries()) {
    text(1001 + i, `\n\`\`\`chart\n${chart(type)}\n\`\`\``);
    const plot = log(page).getByRole("img", { name: `A ${type}` });
    await plot.waitFor();
    // By the keyboard, from either end.
    const read = log(page).getByText("The month with number 39");
    await plot.press("ArrowLeft");
    await read.last().waitFor();
    await log(page).getByText("3,900 ms").last().waitFor();
    await plot.press("Escape");
    await expect.poll(() => log(page).getByText("3,900 ms").count()).toBe(0);
    // By a finger, which leaves it there.
    await plot.scrollIntoViewIfNeeded();
    const { x: left, y: top } = (await plot.boundingBox())!;
    await page.touchscreen.tap(left + 200, top + 100);
    await log(page)
      .getByText(/^[\d,]+ ms$/)
      .first()
      .waitFor();
    // As a table, which has all.
    const buttons = log(page).getByRole("button", { name: "Table" });
    await buttons.last().click();
    expect(await log(page).getByRole("row").count()).toBe(41);
    await log(page).getByRole("button", { name: "Chart" }).click();
  }
  // What a cell says is text here too, and nothing is wider than the page.
  expect(await log(page).locator("b").count()).toBe(0);
  expect(await log(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
});

test("a chart that an answer changed has its versions, and other scales", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const x = ["1900", "1950", "2000", "2020"];
  const world = { name: "Mundo", y: [1600, 2500, 6100, 7800] };
  const spain = { name: "España", y: [18.6, 28, 40.5, 47.4], color: "red" };
  const say = (n: number, title: string, series: object[]) => {
    const text = `Hecho.\n\`\`\`chart\n${JSON.stringify({ type: "line", title, unit: "M", x, series })}\n\`\`\``;
    pretend.tell({ said: { task: 1, n, kind: "text", text } });
    pretend.tell({ said: { task: 1, n: n + 1, kind: "turn", text: "", total_ns: 1, model_ns: 1 } });
    pretend.tell({ said: { task: 1, n: n + 2, kind: "you", text: "otra" } });
  };
  say(1001, "Población", [{ ...world, name: "Total" }]);
  const versions = log(page).getByRole("group", { name: "Versions of the chart" });
  await log(page)
    .getByRole("img", { name: /^Población\./ })
    .waitFor();
  expect(await versions.count()).toBe(0);
  say(1011, "Mundo y España", [world, spain]);
  await versions.getByText("Version 2 of 2").waitFor();
  const last = log(page).getByRole("figure").last();
  // Flat beside the other, it has its axis at the right, though nobody said so.
  await last.getByText("M, right axis").or(last.getByText("right axis")).first().waitFor();
  const scale = last.getByLabel("Scale");
  await last.hover();
  expect(await scale.inputValue()).toBe("two");
  await scale.selectOption("index");
  await last.getByText("the first of each is 100").waitFor();
  await scale.selectOption("one");
  expect(await last.getByText("right axis").count()).toBe(0);
  await versions.getByRole("button", { name: "Version before" }).click();
  await versions.getByText("Version 1 of 2").waitFor();
  expect(await last.locator("figcaption").textContent()).toContain("Población");
  await versions.getByRole("button", { name: "Version after" }).click();
  expect(await last.locator("figcaption").textContent()).toContain("Mundo y España");
});

test("figures are drawn, one for each thing to explain", async () => {
  await using at = await open("conversation", { viewport: { width: 390, height: 800 } });
  const { page, pretend } = at;
  await page.getByRole("button", { name: "Tasks" }).click();
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const figure = async (n: number, type: string, items: object[]) => {
    const block = JSON.stringify({ type, title: `Some ${type}`, items });
    const text = `\n\`\`\`figure\n${block}\n\`\`\``;
    pretend.tell({ said: { task: 1, n, kind: "text", text } });
    const drawn = log(page)
      .getByRole("figure")
      .filter({ hasText: `Some ${type}` });
    await drawn.waitFor();
    return drawn;
  };
  const name = "<b>A</b> `code`";
  const steps = await figure(1001, "steps", [{ name, result: "4" }, { name: "Then" }]);
  expect(await steps.getByRole("listitem").allInnerTexts()).toEqual([
    "1\n<b>A</b> code\n4",
    "2\nThen",
  ]);
  const guide = await figure(1006, "guide", [
    { name, run: "cd a\nls <b>", check: "It says b" },
    { name: "Then" },
  ]);
  const now = guide.locator("[aria-current=step]");
  expect(await now.innerText()).toContain("ls <b>");
  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await guide.getByRole("button", { name: "Copy" }).click();
  await guide.getByRole("button", { name: "Copied" }).waitFor();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("cd a\nls <b>");
  await guide.getByRole("button", { name: "Step 1 done" }).click();
  expect(await now.innerText()).toContain("Then");
  await guide.getByRole("button", { name: "Step 1 done" }).click();
  expect(await now.innerText()).toContain("ls <b>");
  const options = await figure(1002, "options", [
    { name: "Large", bad: "slow" },
    { name: "Small", good: ["fast"], best: true },
  ]);
  const best = options
    .getByRole("listitem")
    .filter({ has: page.getByRole("img", { name: "Best" }) });
  expect(await best.getByRole("img", { name: "For" }).count()).toBe(1);
  expect(await best.getByRole("img", { name: "Against" }).count()).toBe(0);
  const change = await figure(1003, "change", [
    { name: "Start", before: "9 s", after: "3 s" },
    { name: "Size", before: "2 MB", after: "2 MB" },
  ]);
  expect(await change.innerText()).toMatch(/Before:\s+9 s[^]*After:\s+3 s[^]*= 2 MB/);
  const time = await figure(1004, "time", [
    { name: "Half", from: 0, to: 5 },
    { name: "End", from: 10 },
  ]);
  const [line, half, end] = await Promise.all(
    ["line", "rect", "circle"].map((of) => time.locator(of).first().boundingBox()),
  );
  expect(half!.width / line!.width).toBeCloseTo(0.5, 1);
  expect(end!.x + end!.width).toBeCloseTo(line!.x + line!.width, -1);
  const parts = await figure(1005, "parts", [{ name: "Cell", items: ["Memory", "Files"] }]);
  expect(await parts.getByRole("listitem").count()).toBe(3);
  expect(await log(page).locator("b").count()).toBe(0);
  expect(await log(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
});

test("a diagram is drawn, and turns where it has no room", async () => {
  await using at = await open("conversation", { viewport: { width: 1000, height: 800 } });
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const mermaid = (n: number, text: string) =>
    pretend.tell({ said: { task: 1, n, kind: "text", text: `\n\`\`\`mermaid\n${text}\n\`\`\`` } });
  mermaid(
    1001,
    "flowchart LR\nA[<b>One</b>] -->|then| B[A second step] --> C[The third] --> D[Last]",
  );
  const drawn = log(page).getByRole("img", {
    name: "Diagram. <b>One</b> to A second step: then. A second step to The third. The third to Last",
  });
  const across = (await drawn.boundingBox())!;
  expect(across.width).toBeGreaterThan(across.height);
  await page.setViewportSize({ width: 390, height: 800 });
  await expect
    .poll(async () => {
      const { width, height } = (await drawn.boundingBox())!;
      return width < height;
    })
    .toBe(true);
  mermaid(1002, "sequenceDiagram\nYou->>Page: A message\nPage-->>You: Its answer");
  await log(page)
    .getByRole("img", { name: "Sequence. You to Page: A message. Page to You: Its answer" })
    .waitFor();
  // A chain is in one row where it has room, however it was written.
  await page.setViewportSize({ width: 1000, height: 800 });
  mermaid(1004, "flowchart TD\nX[In] --> Y[Through] --> Z[Out]");
  const chain = log(page).getByRole("img", { name: "Diagram. In to Through. Through to Out" });
  const high = async () => (await chain.boundingBox())!.height;
  expect(await high()).toBeLessThan(60);
  await page.setViewportSize({ width: 390, height: 800 });
  await chain.waitFor();
  // What is not read is its code.
  mermaid(1003, "gantt\ntitle A plan");
  await log(page).getByText("title A plan").waitFor();
  expect(await log(page).locator("b").count()).toBe(0);
  expect(await log(page).evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
});

test("what moves plays once by itself, and then a step at a time", async () => {
  await using at = await open("conversation", { viewport: { width: 800, height: 800 } });
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const items = [
    { text: "First", rows: { Queue: ["Ann", "Bob"], Desk: [] } },
    { text: "Ann goes", rows: { Queue: ["Bob"], Desk: ["Ann"] }, on: "Ann" },
  ];
  const block = JSON.stringify({ type: "play", title: "Who is next", items });
  const text = `\n\`\`\`figure\n${block}\n\`\`\``;
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const figure = log(page).getByRole("figure");
  const button = (name: string) => figure.getByRole("button", { name, exact: true });
  await button("Pause").waitFor();
  await button("Play again").waitFor();
  const ann = figure.getByText("Ann", { exact: true });
  const top = async () => (await ann.boundingBox())!.y;
  const [bob] = [await figure.getByText("Bob", { exact: true }).boundingBox()];
  expect(await top()).toBeGreaterThan(bob!.y);
  await button("Step back").click();
  expect(await top()).toBe(bob!.y);
  expect(await button("Step back").count()).toBe(0);
  await button("Step on").click();
  await expect.poll(top).toBeGreaterThan(bob!.y + 60);
  expect(await button("Step on").count()).toBe(0);
  // Who does not see it has it as a list.
  expect(await figure.getByRole("listitem").allTextContents()).toEqual([
    "First Queue: Ann, Bob. Desk: ",
    "Ann goes Queue: Bob. Desk: Ann",
  ]);
});

test("nothing moves by itself for who asked for less motion", async () => {
  await using at = await open("conversation", { reducedMotion: "reduce" });
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const text = "\n```mermaid\nflowchart LR\nA[One] -->|asks| B[Two] --> C[Three]\n```";
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const figure = log(page).getByRole("figure");
  await figure.waitFor();
  await page.waitForTimeout(300);
  expect(await figure.locator("circle").count()).toBe(0);
  expect(await figure.locator(".stroke-accent").count()).toBe(0);
  await figure.getByRole("button", { name: "Step on" }).click();
  // It is there at once.
  expect(await figure.locator(".stroke-accent rect").count()).toBe(1);
  expect(await figure.locator("circle").count()).toBe(0);
});

test("a chain whose arrows say nothing stands still", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const text = "\n```mermaid\nflowchart LR\nA[One] --> B[Two] --> C[Three]\n```";
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const figure = log(page).getByRole("figure");
  await figure.getByRole("img", { name: "Diagram. One to Two. Two to Three" }).waitFor();
  expect(await figure.getByRole("button", { name: /^(Pause|Play again|Step on)$/ }).count()).toBe(
    0,
  );
  expect(await figure.locator("circle").count()).toBe(0);
});

test("a word and the part of the drawing that it names point at each other", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const text =
    "The agent asks the Local model.\n\n```mermaid\nflowchart LR\nA[Agent] --> B[Local model] --> C[Python]\n```";
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const figure = log(page).getByRole("figure");
  const word = (name: string) => log(page).getByRole("button", { name, exact: true });
  const part = (name: string) => figure.locator(`[data-tied="${name}"]`);
  const on = () =>
    log(page)
      .locator("[data-on]")
      .evaluateAll((all) => all.map((e) => e.textContent));
  const seen = (name: string) => part(name).evaluate((e) => Number(getComputedStyle(e).opacity));
  await part("python").waitFor();
  await word("Local model").hover();
  expect(await on()).toEqual(["Local model", "Local model"]);
  await expect.poll(() => seen("agent")).toBeLessThan(0.5);
  expect(await seen("local model")).toBe(1);
  // The other way, and where no word names it.
  await part("agent").hover();
  expect(await on()).toEqual(["agent", "Agent"]);
  await part("python").hover();
  expect(await on()).toEqual([]);
  await expect.poll(() => seen("agent")).toBe(1);
  // A press keeps it until the next, and so do the keys.
  await part("agent").click();
  await page.mouse.move(0, 0);
  expect(await on()).toEqual(["agent", "Agent"]);
  await part("agent").click();
  await page.mouse.move(0, 0);
  expect(await on()).toEqual([]);
  await word("agent").focus();
  await page.keyboard.press("Enter");
  expect(await on()).toEqual(["agent", "Agent"]);
  await page.keyboard.press("Escape");
  expect(await on()).toEqual([]);
});

test("an answer in slides is read as its reader wants", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const flow = (a: string, b: string) => `\`\`\`mermaid\nflowchart LR\n${a} --> ${b}\n\`\`\`\n`;
  let text = `It stays here.\n\n[slide] Comes in\n${flow("Letter", "Agent")}The Agent reads it.\n[slide] Dec`;
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const grow = (add: string) => {
    pretend.tell({ more: { task: 1, n: 1001, at: text.length, text: add } });
    text += add;
  };
  const tab = (name: string) => log(page).getByRole("tab", { name });
  const panel = log(page).getByRole("tabpanel");
  await expect.poll(() => panel.getByRole("img").count()).toBe(1);
  // More of it comes: the names are there, and the reader stays.
  grow(`ides\n${flow("Agent", "Python")}It asks Python.\n[slide] Answers\nDone.`);
  await tab("3 Answers").waitFor();
  expect(await panel.textContent()).toContain("reads it.");
  // Any of them is a press away, by keys too, and what was not seen is drawn.
  await tab("2 Decides").click();
  await expect.poll(() => panel.getByRole("img").count()).toBe(1);
  expect(await panel.textContent()).toContain("It asks Python.");
  await page.keyboard.press("End");
  expect(await tab("3 Answers").getAttribute("aria-selected")).toBe("true");
  expect(await panel.textContent()).toBe("Done.");
  await log(page).getByRole("button", { name: "‹ Decides" }).click();
  expect(await tab("2 Decides").getAttribute("aria-selected")).toBe("true");
  // All of them, their text alone, and what was chosen is for the next too.
  const way = (name: string) => log(page).getByRole("button", { name, exact: true });
  await way("All").click();
  await expect.poll(() => log(page).getByRole("figure").getByRole("img").count()).toBe(2);
  await way("Text").click();
  expect(await log(page).getByRole("figure").count()).toBe(0);
  for (const said of ["The Agent reads it.", "It asks Python.", "Done."])
    expect(await log(page).getByText(said).count()).toBe(1);
  const other = "[slide] One more\na\n[slide] And another\nb";
  pretend.tell({ said: { task: 1, n: 1002, kind: "text", text: `x\n${other}` } });
  await log(page).getByRole("heading", { name: "And another" }).waitFor();
  expect(await log(page).getByRole("tab").count()).toBe(0);
});

test("nothing that has room has a bar to scroll", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const block = (kind: string, of: unknown) =>
    `\`\`\`${kind}\n${typeof of === "string" ? of : JSON.stringify(of)}\n\`\`\`\n`;
  const items = ["Primero", "Segundo"].map((name) => ({ name, text: "Un paso que se explica" }));
  const slides = [
    [
      "Resumen",
      block("mermaid", "flowchart TD\nA[Teoría de cuerdas] --> B[Predicciones y pruebas]"),
    ],
    ["Concepto básico", block("figure", { type: "steps", title: "Pasos", items })],
    [
      "Vibraciones y partículas",
      block("chart", { type: "bar", x: ["a", "b"], series: [{ name: "n", y: [1, 2] }] }),
    ],
    ["Dimensiones adicionales", "| Una | Otra |\n|---|---|\n| 1 | 2 |\n\n$$x^2 + \\frac{1}{2}$$\n"],
    ["Predicciones y pruebas", block("mermaid", "sequenceDiagram\nAna->>Luis: hola")],
  ];
  const text = `Listo.\n\n${slides.map(([name, of]) => `[slide] ${name}\n${of}Un texto.\n`).join("")}`;
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const tabs = log(page).getByRole("tab");
  await expect.poll(() => tabs.count()).toBe(5);
  /** What scrolls although all but a margin of it fits. */
  const bars = () =>
    log(page).evaluate((e) =>
      [...e.querySelectorAll("*")]
        .filter((e) => {
          const { overflowX, overflowY, scrollbarWidth } = getComputedStyle(e);
          const over = [
            /auto|scroll/.test(overflowX) && e.scrollWidth - e.clientWidth,
            /auto|scroll/.test(overflowY) && e.scrollHeight - e.clientHeight,
          ];
          return scrollbarWidth !== "none" && over.some((by) => by && by <= 24);
        })
        .map((e) => `${e.tagName} ${e.className} ${e.scrollWidth}/${e.clientWidth}`),
    );
  for (const width of [1440, 1100, 1010, 900, 390]) {
    await page.setViewportSize({ width, height: 900 });
    for (let i = 0; i < 5; i++) {
      await tabs.nth(i).click();
      await page.waitForTimeout(50);
      expect(await bars(), `${width} wide, slide ${i + 1}`).toEqual([]);
    }
    // Their names have one line, with no bar under it, and stay in sight.
    const names = log(page).getByRole("tablist");
    expect(
      await names.evaluate((e: HTMLElement) => e.offsetHeight - e.clientHeight),
    ).toBeLessThanOrEqual(1);
    if (width > 390)
      expect(await names.evaluate((e) => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(0);
  }
});

test("a picture that the task made is seen, and no other is asked for", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const asked: string[] = [];
  page.on("request", (r) => asked.push(r.url()));
  const dot =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const hex = (path: string) => Buffer.from(path).toString("hex");
  const has = (path: string) =>
    (pretend.pictures[hex(path)] = new Uint8Array(Buffer.from(dot, "base64")));
  has("/out/año.png");
  pretend.pictures[hex("/bad.png")] = new Uint8Array([1, 2, 3]);
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const tell = (n: number, text: string) =>
    pretend.tell({ said: { task: 1, n, kind: "text", text: `\n${text}` } });
  tell(
    1001,
    "![The curve](out/año.png) ![b](/none.png) ![c](/bad.png) ![d](https://x.example/d.png)",
  );
  const seen = log(page).getByRole("img", { name: "The curve" });
  await expect.poll(() => seen.evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(1);
  await log(page).getByText("(/none.png: not shown, there is none)").waitFor();
  await log(page).getByText("(/bad.png: not shown, its bytes make no picture)").waitFor();
  await log(page).getByText("(https://x.example/d.png)").waitFor();
  expect(asked.filter((url) => url.includes("x.example"))).toEqual([]);
});

test("an answer shows eight pictures at most", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const text = Array.from({ length: 9 }, (_, i) => `![p${i}](/${i}.png)`).join("\n\n");
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text: `\n${text}` } });
  await log(page).getByText("(/8.png: not shown, an answer shows 8 at most)").waitFor();
  await log(page).getByText("(/7.png: not shown, there is none)").waitFor();
});

test("who reads above stays there while an answer comes", async () => {
  await using at = await open("conversation", { viewport: { width: 1000, height: 300 } });
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const lines = (from: number, n: number) =>
    Array.from({ length: n }, (_, i) => `- line ${from + i}\n`).join("");
  let text = lines(0, 40);
  pretend.tell({ said: { task: 1, n: 1001, kind: "text", text } });
  const last = (n: number) => log(page).getByText(`line ${n}`, { exact: true });
  await last(39).waitFor();
  const grow = (n: number) => {
    const add = lines(n, 20);
    pretend.tell({ more: { task: 1, n: 1001, at: text.length, text: add } });
    text += add;
  };
  const inView = (n: number) =>
    last(n).evaluate((e) => {
      const { top, bottom } = e.getBoundingClientRect();
      const view = e.closest("[role=log]")!.getBoundingClientRect();
      return top >= view.top && bottom <= view.bottom;
    });
  grow(40);
  await expect.poll(() => inView(59)).toBe(true);
  await last(20).evaluate((e) => e.scrollIntoView({ block: "center" }));
  const before = await last(20).boundingBox();
  grow(60);
  await last(79).waitFor();
  await page.waitForTimeout(100);
  expect((await last(20).boundingBox())!.y).toBeCloseTo(before!.y, 0);
});

test("a slow conversation has a shape, and what is sent shows at once", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  let arrive = () => {};
  pretend.held = new Promise((next) => (arrive = next));
  // One with news was asked for already.
  await page.reload();
  await row(page, "The checkout test").click();
  await page.getByRole("status", { name: "Loading" }).waitFor();
  arrive();
  await log(page).getByText("Ten of ten pass.").waitFor();
  pretend.slow = 60_000;
  await send(page, "How long?");
  await log(page).getByText("How long?").waitFor();
  expect(await box(page).inputValue()).toBe("");
  await log(page).getByText("Thinking").waitFor();
  await row(page, /checkout test.*, working/).waitFor();
});

test("a message that does not arrive says so and can be sent again", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  await page.route("**/do", (route) => route.abort());
  await send(page, "Are you there?");
  await log(page).getByText("Not sent: it may not have arrived.").waitFor();
  await page.unroute("**/do");
  const again = log(page).getByRole("button", { name: "Send again" });
  await again.last().click();
  await log(page).getByText("This is a pretend answer").waitFor();
  expect(await log(page).getByText("Are you there?").count()).toBe(1);
  expect(await log(page).getByText("it may not have arrived.").count()).toBe(0);
  pretend.down = true;
  await page.reload();
  await page.getByText("The server does not answer. Trying again.").waitFor();
  pretend.down = false;
  await row(page, "The checkout test").waitFor();
});

test("a message waits for an agent that did not start", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, /Look for a race.*, not started/).click();
  await log(page).getByText("the VM has no memory for one more agent").waitFor();
  await log(page).getByText("rhizo down", { exact: true }).waitFor();
  const again = log(page).getByRole("button", { name: "Try again" });
  pretend.down = true;
  await again.click();
  await log(page).getByText("Not tried: it may not have arrived.").waitFor();
  pretend.down = false;
  pretend.full = true;
  await again.click();
  await send(page, "And the tests");
  await log(page).getByText("And the tests").waitFor();
  expect(await log(page).getByText("This is a pretend answer").count()).toBe(0);
  pretend.full = false;
  await again.click();
  await log(page).getByText("This is a pretend answer").nth(1).waitFor();
  expect(await log(page).innerText()).toMatch(/Look for a race[^]*answer[^]*And the tests/);
  expect(await again.count()).toBe(0);
});

test("a task is deleted once one says so, and in every page", async () => {
  await using at = await open("conversation");
  const { page, pretend, context, url } = at;
  const other = await context.newPage();
  await other.goto(`${url}`);
  for (const one of [page, other]) await row(one, "The checkout test").click();
  const button = page.getByRole("button", { name: "Delete task" });
  await button.click();
  await page.keyboard.press("Enter");
  // The first is to keep it, and one is where one was.
  await expect.poll(() => button.evaluate((b) => b === document.activeElement)).toBe(true);
  await button.click();
  await page.keyboard.press("Escape");
  await button.click();
  pretend.down = true;
  const sure = page.getByRole("button", { name: "Delete", exact: true });
  await sure.click();
  await page.getByText("Not deleted: it may not have arrived.").waitFor();
  await log(page).getByText("Ten of ten pass.").waitFor();
  pretend.down = false;
  await button.click();
  await sure.click();
  for (const one of [page, other]) {
    await one.getByText("What should we do?").waitFor();
    expect(await row(one, "The checkout test").count()).toBe(0);
  }
  await expect.poll(() => box(page).evaluate((b) => b === document.activeElement)).toBe(true);
  await send(page, "Another");
  await log(page).getByText("This is a pretend answer").waitFor();
});

test("an answer is stopped, and its message is in the box again", async () => {
  await using site = await open("conversation");
  const { page, pretend } = site;
  const stop = page.getByRole("button", { name: "Stop", exact: true });
  pretend.slow = 60_000;
  await page.getByRole("button", { name: "New task" }).click();
  await send(page, "Count to a million");
  await stop.waitFor();
  // By keyboard, from what one writes meanwhile.
  await box(page).fill("then this");
  await box(page).press("Tab");
  await page.keyboard.press("Enter");
  await log(page).getByText("Stopped. The conversation and its files are as they were").waitFor();
  await page.waitForFunction(() => document.activeElement?.id === "message");
  expect(await box(page).inputValue()).toBe("Count to a million\nthen this");
  expect(await stop.count()).toBe(0);

  pretend.slow = 20;
  await send(page, "Count to ten");
  await log(page).getByText("Worked").waitFor();
  // The stopped answer does not go on beside the new one.
  expect(await log(page).getByText("a pretend answer").count()).toBe(1);

  pretend.slow = 60_000;
  pretend.noStop = "the VM has no memory for the copy that takes";
  await send(page, "Another");
  await log(page).getByText(`cannot be stopped: ${pretend.noStop}.`).waitFor();
  expect(await stop.count()).toBe(0);
});

test("what snippets kept is said to be gone only where it is", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const task = { state: "idle", busy_ms: null, answer: 0, cut: false, bare: false } as const;
  for (const [id, keeps] of [[90, true] as const, [91, undefined] as const]) {
    const name = `Task ${id}`;
    pretend.tell({ task: { ...task, id, name, keeps } });
    pretend.tell({ said: { task: id, n: 5000 + id, kind: "stopped", text: "" } });
    await row(page, name).click();
    const stopped = log(page).getByText("Stopped. The conversation and its files are");
    await stopped.waitFor();
    await page.getByRole("button", { name: "Try several ideas" }).click();
    await page.getByText("Each idea is tried in a copy").waitFor();
    expect(await page.getByText("What snippets kept").count()).toBe(keeps ? 0 : 2);
  }
});

test("several ideas are tried, one is used and another comes back", async () => {
  await using site = await open("conversation");
  const { page, pretend } = site;
  pretend.slow = 20;
  const button = (name: string) => page.getByRole("button", { name, exact: true });
  const idea = (n: number) => page.getByRole("textbox", { name: `Idea ${n}` });
  const names = () => page.getByRole("navigation").getByRole("listitem").allTextContents();
  await button("New task").click();
  await send(page, "Name the ship");
  await log(page).getByText("Worked").waitFor();
  const before = await names();

  // By keyboard, from what one was writing.
  await box(page).fill("Something short");
  await box(page).press("Tab");
  await page.keyboard.press("Enter");
  await idea(2).waitFor();
  expect(await idea(1).inputValue()).toBe("Something short");
  expect(await button("Try them").isDisabled()).toBe(true);
  await page.keyboard.type("Something old");
  pretend.full = true;
  await button("Try them").click();
  await page.getByText("Not tried: the VM has no memory.").waitFor();
  expect(await idea(2).inputValue()).toBe("Something old");
  pretend.full = false;
  await button("Try them").click();

  // The first is shown, with what was said before and its own idea alone.
  await page.getByRole("heading", { name: "Something short" }).waitFor();
  await log(page).getByText("Name the ship").waitFor();
  await log(page).getByText("Something short").waitFor();
  expect(await log(page).getByText("Something old").count()).toBe(0);
  const with2 = await names();
  expect(with2.length).toBe(before.length + 2);
  const at = with2.findIndex((n) => n.startsWith("Name the ship"));
  expect(with2[at + 1]).toStartWith("Something short, an idea");
  expect(with2[at + 2]).toStartWith("Something old, an idea");
  // An idea is no place to try ideas from.
  await log(page).getByText("Worked").nth(1).waitFor();
  expect(await button("Try several ideas").count()).toBe(0);

  await row(page, "Something old").click();
  await button("Use this one").click();
  await page.getByRole("heading", { name: "Name the ship" }).waitFor();
  await log(page).getByText("Something old").waitFor();
  expect((await names()).length).toBe(before.length);
  await page.getByText("2 set aside").click();
  await button("Something short").click();
  expect(await box(page).count()).toBe(0);
  await button("Bring back").click();
  await box(page).waitFor();
  expect((await names()).length).toBe(before.length + 1);
  // Its copies have its model, and are named before it is changed.
  await page.getByRole("button", { name: "Model:" }).click();
  await page.getByText("changed for the copies too: “Name the ship").waitFor();
});

test("the files of a task show, and what changed in them", async () => {
  await using site = await open("conversation");
  const { page, pretend } = site;
  pretend.slow = 20;
  const files = page.getByRole("region", { name: "Files" });
  const entry = (name: string) => files.getByRole("listitem").filter({ hasText: name });
  await row(page, "The checkout test").click();
  await page.getByRole("button", { name: "Files" }).click();
  await entry("notes.md").getByText("changed, 34 bytes").waitFor();
  expect(await log(page).count()).toBe(0);
  expect(await files.getByText("What snippets write").count()).toBe(1);

  await entry("notes.md").getByText("notes.md").click();
  const side = (of: string) => entry("notes.md").locator(`[data-side=${of}]`).allInnerTexts();
  await entry("notes.md").getByText("Its name is Ada.").waitFor();
  const told = async (of: string) => (await side(of)).map((t) => t.replace(/\s+/g, " ").trim());
  expect(await told("was")).toEqual(["1 # The ship", "2 − It has no name."]);
  expect(await told("is")).toEqual(["1 # The ship", "2 + Its name is Ada."]);
  // One that is gone shows what it was.
  await entry("old.txt").getByText("old.txt").click();
  await entry("old.txt").getByText("gone").waitFor();
  expect(await entry("old.txt").getByText("no such file").count()).toBe(0);

  // Once the task has answered they are read again.
  const { files: list } = pretend.files as { files: ReturnType<typeof file>[] };
  pretend.files = { files: [...list, file("/tmp/new.txt", { change: "added" })], more: true };
  await send(page, "Write another");
  // What was sent shows, not the files.
  await log(page).getByText("Write another").waitFor();
  await page.getByRole("button", { name: "Files" }).click();
  await entry("new.txt").waitFor();
  await files.getByText("It has more files than are listed.").waitFor();

  pretend.files = { files: [file("/a")], more: false, why: "it began before this page" };
  await page.getByRole("button", { name: "Read again" }).click();
  await files.getByText("What changed cannot be told: it began before this page.").waitFor();
  expect(await files.getByText("Changed since it began").count()).toBe(0);
  pretend.files = "its cell has ended";
  await page.getByRole("button", { name: "Read again" }).click();
  await files.getByText("Not read: its cell has ended.").waitFor();

  await page.getByRole("button", { name: "Files" }).click();
  await log(page).getByText("Write another").waitFor();
});

test("notes on lines of two files are sent as one message", async () => {
  await using site = await open("conversation");
  const { page } = site;
  const files = page.getByRole("region", { name: "Files" });
  const entry = (name: string) => files.getByRole("listitem").filter({ hasText: name });
  const notes = page.getByRole("region", { name: "Your notes" });
  const note = async (name: string, line: string, text: string) => {
    await entry(name).getByRole("button", { name: line, exact: true }).click();
    await page.keyboard.type(text);
  };
  await row(page, "The checkout test").click();
  await page.getByRole("button", { name: "Files" }).click();
  for (const name of ["notes.md", "plan.md"]) await entry(name).getByText(name).click();
  await note("plan.md", "Note on line 1", "Where to?");
  await note("notes.md", "Note on line 2", "Call it Grace.");
  await note("notes.md", "Note on line 2 as it was", "Say why.");
  await note("notes.md", "Note on line 1", "Not this.");
  await notes.getByRole("button", { name: "Remove the note on /tmp/notes.md, line 1" }).click();

  // They stay while the files are read again, and what was said is looked at.
  const button = page.getByRole("button", { name: "Files" });
  await page.getByRole("button", { name: "Read again" }).click();
  await button.click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  await button.click();
  expect(await notes.getByRole("listitem").count()).toBe(3);
  await entry("notes.md").getByText("notes.md").click();
  expect(
    await files.getByLabel("Note on /tmp/notes.md, line 2", { exact: true }).inputValue(),
  ).toBe("Call it Grace.");

  await notes.getByRole("button", { name: "Send 3 notes as one message" }).click();
  const said = await log(page).getByText("Notes on your files:").innerText();
  expect(said).toBe(`Notes on your files:

/tmp/notes.md, line 2 as it was:
> It has no name.
Say why.

/tmp/notes.md, line 2:
> Its name is Ada.
Call it Grace.

/tmp/plan.md, line 1:
> Set sail.
Where to?`);
  await button.click();
  await entry("plan.md").waitFor();
  expect(await notes.count()).toBe(0);
});

test("a long file shows what is near its changes, and then all", async () => {
  await using site = await open("conversation", { viewport: { width: 390, height: 700 } });
  const { page, pretend } = site;
  const lines = Array.from({ length: 5000 }, (_, i) => `line ${i + 1}`);
  const text = (of: string[]) => ({ text: of.join("\n") });
  pretend.files = { files: [file("/a", { change: "changed" })], more: false };
  pretend.contents["/a"] = { was: text(lines), is: text(lines.with(99, "another")) };
  await page.getByRole("button", { name: /^Tasks/ }).click();
  await row(page, "The checkout test").click();
  await page.getByRole("button", { name: "Files" }).click();
  const files = page.getByRole("region", { name: "Files" });
  await files.getByText("/a").click();
  await files.getByText("another").waitFor();
  expect(
    await files
      .getByText(/^line /)
      .filter({ visible: true })
      .count(),
  ).toBe(7);
  const wide = () => page.evaluate(() => document.documentElement.scrollWidth);
  expect(await wide()).toBe(390);
  await files.getByRole("button", { name: "96 lines as before" }).click();
  await files.getByText("The rest is not shown.").waitFor();
  await files.getByText("line 2000", { exact: true }).filter({ visible: true }).waitFor();
  expect(await files.getByText("line 2001", { exact: true }).count()).toBe(0);
});

test("a task says when its agent has no tools", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  const says = page.getByText("Its agent has no tools: it can only talk.");
  expect(await says.count()).toBe(0);
  const task = { state: "idle", busy_ms: null, answer: 0, cut: false, bare: true } as const;
  pretend.tell({ task: { ...task, id: 90, name: "Only talk" } });
  await row(page, "Only talk").click();
  await says.waitFor();
});

test("a draft stays with its task", async () => {
  await using at = await open("twenty-tasks");
  const { page, pretend } = at;
  await row(page, "Fix the failing test").click();
  await box(page).fill("half a mess");
  await box(page).press("ArrowLeft");
  pretend.tell({
    task: {
      id: 3,
      name: "Find the slow query",
      state: "idle",
      busy_ms: null,
      answer: 1000,
      cut: false,
      bare: false,
    },
  });
  await row(page, /slow query.*, new answer/).click();
  expect(await box(page).inputValue()).toBe("");
  await row(page, "Fix the failing test").click();
  expect(await box(page).inputValue()).toBe("half a mess");
});

test("pages that nobody sees hold no connection", async () => {
  await using at = await open("conversation");
  const { page, pretend, context, url } = at;
  // More than a browser opens to one server. Headless pages are all seen:
  // these are told that they are not.
  for (let i = 0; i < 8; i++) {
    const other = await context.newPage();
    await other.goto(url);
    await other.getByRole("button", { name: "New task" }).waitFor({ timeout: 4000 });
    await other.evaluate(() => {
      Object.defineProperty(document, "visibilityState", { value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await expect.poll(() => pretend.heard).toBe(1);
  }
  await row(page, "The checkout test").click();
  await send(page, "Still there?");
  await log(page).getByText("This is a pretend answer").waitFor();
});

test("news are what this browser has not shown", async () => {
  await using at = await open("twenty-tasks");
  const { page } = at;
  const news = row(page, "new answer");
  const before = await news.count();
  expect(before).toBeGreaterThan(5);
  await news.first().click();
  await expect.poll(() => news.count()).toBe(before - 1);
  await page.reload();
  await expect.poll(() => news.count()).toBe(before - 1);
});

test("single keys work in the compact mode alone, and never while one types", async () => {
  await using at = await open("twenty-tasks");
  const { page } = at;
  const current = page.getByRole("navigation").locator("[aria-current=true]");
  await row(page, "Fix the failing test").click();
  await page.keyboard.press("j");
  expect(await current.innerText()).toContain("Fix the failing test");
  await page.getByRole("button", { name: "Compact" }).click();
  await page.keyboard.press("j");
  expect(await current.innerText()).toContain("Write the release notes");
  await page.keyboard.press("/");
  await expect.poll(() => box(page).evaluate((e) => e === document.activeElement)).toBe(true);
  await page.keyboard.type("jkan/");
  expect(await box(page).inputValue()).toBe("jkan/");
  expect(await current.innerText()).toContain("Write the release notes");
  await page.keyboard.press("Escape");
  await page.keyboard.press("k");
  expect(await current.innerText()).toContain("Fix the failing test");
  await page.keyboard.press("Control+j");
  expect(await current.innerText()).toContain("Fix the failing test");
  await page.keyboard.press("n");
  await page.getByText("What should we do?").waitFor();
  // The mode is this browser's.
  await page.reload();
  await page.getByText("leave the box").waitFor();
});

test("a phone shows the tasks or one of them, and nothing is wider than it", async () => {
  await using at = await open("twenty-tasks", {
    viewport: { width: 320, height: 640 },
    hasTouch: true,
    isMobile: true,
  });
  const { page } = at;
  const tasks = page.getByRole("button", { name: /^Tasks/ });
  const list = page.getByRole("navigation");
  const fits = async () =>
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
  for (const mode of ["Comfortable", "Compact"]) {
    await tasks.tap();
    await page.getByRole("button", { name: mode }).tap();
    expect(await box(page).isVisible()).toBe(false);
    await fits();
    await row(page, "Fix the failing test").tap();
    await log(page).waitFor();
    expect(await list.isVisible()).toBe(false);
    await fits();
    await send(page, `${"word ".repeat(40)}${"long".repeat(60)}`);
    await log(page).getByText("longlong").last().waitFor();
    await fits();
  }
  // An answer elsewhere can be seen without the list.
  await page.getByRole("button", { name: "Tasks , new answer" }).waitFor();
  await page.getByRole("button", { name: "New task" }).tap();
  await page.getByText("What should we do?").waitFor();
  await fits();
});

test("an answer behind the list of a phone is news", async () => {
  await using at = await open("conversation", { viewport: { width: 360, height: 640 } });
  const { page, pretend } = at;
  const tasks = page.getByRole("button", { name: /^Tasks/ });
  await tasks.click();
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  pretend.slow = 300;
  await send(page, "How long?");
  await log(page).getByText("Thinking").waitFor();
  await tasks.click();
  await row(page, /checkout test.*, new answer/).waitFor();
  // With room for both it is seen.
  await page.setViewportSize({ width: 1000, height: 640 });
  await log(page).getByText("This is a pretend answer").waitFor();
  await expect.poll(() => row(page, /checkout test.*, new answer/).count()).toBe(0);
});

for (const width of [360, 1280])
  test(`all is reached by keyboard alone, ${width} wide`, async () => {
    await using at = await open("twenty-tasks", { viewport: { width, height: 700 } });
    const { page, pretend } = at;
    for (const { event } of (await recording("conversation")).slice(1)) pretend.tell(event);
    if (width < 768) await page.getByRole("button", { name: "Tasks , new answer" }).waitFor();
    else await row(page, "The checkout test").waitFor();
    const keys = page.keyboard;
    const has = () =>
      page.evaluate(() => {
        const at = document.querySelector<HTMLElement>(":focus");
        return at?.getAttribute("aria-label") ?? at?.innerText ?? "";
      });
    /** Tab until `name` has the focus, which can be seen. */
    const reach = async (name: string) => {
      for (let i = 0; i < 12; i++) {
        if ((await has()).includes(name)) {
          const outline = page.locator(":focus").evaluate((e) => getComputedStyle(e).outlineStyle);
          return expect(await outline).toBe(name === "Message" ? "none" : "solid");
        }
        await keys.press("Tab");
      }
      throw new Error(`Tab does not reach ${name}`);
    };
    await expect.poll(has).toBe("Message");
    await keys.press("Escape");
    if (width < 768) {
      await reach("Tasks");
      await keys.press("Enter");
    }
    await reach("The checkout test");
    await keys.press("ArrowDown");
    await reach("Look for a race");
    await keys.press("ArrowUp");
    await reach("The checkout test");
    await keys.press("Enter");
    await log(page).getByText("Ten of ten pass.").waitFor();
    await reach("Conversation");
    await reach("1 step");
    await keys.press("Enter");
    await log(page).getByText("wrote 61 bytes").waitFor();
    await reach("Message");
    await keys.type("Go on");
    await keys.press("Enter");
    await log(page).getByText("This is a pretend answer").waitFor();
  });

test("an answer moves nobody who reads above, and what is sent is seen", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  pretend.slow = 60_000;
  const says = (from: number) => {
    for (let n = from; n < from + 60; n++)
      pretend.tell({ said: { task: 1, n: 1000 + n, kind: "text", text: `- **line ${n}**` } });
  };
  const top = (text: string) =>
    log(page)
      .getByText(text, { exact: true })
      .evaluate((e) => e.getBoundingClientRect().top);
  says(0);
  await log(page).getByText("line 59", { exact: true }).waitFor();
  await log(page).hover();
  await page.mouse.wheel(0, -1000);
  await expect.poll(() => top("line 59")).toBeGreaterThan(1000);
  const before = await top("line 20");
  says(60);
  await log(page).getByText("line 119", { exact: true }).waitFor();
  expect(Math.abs((await top("line 20")) - before)).toBeLessThan(2);
  await send(page, "And now?");
  const sent = log(page).getByText("And now?");
  await sent.waitFor();
  const { height } = page.viewportSize()!;
  await expect.poll(() => top("And now?")).toBeLessThan(height);
});

test("both modes can be read", async () => {
  await using at = await open("conversation", { viewport: { width: 2000, height: 1000 } });
  const { page } = at;
  await row(page, "The checkout test").click();
  await log(page).getByText("Ten of ten pass.").waitFor();
  for (const mode of ["Comfortable", "Compact"]) {
    await page.getByRole("button", { name: mode }).click();
    const small = await page.evaluate(() =>
      [...document.querySelectorAll<HTMLElement>("body *")]
        .filter((e) => [...e.childNodes].some((n) => n.nodeType === 3) && e.offsetWidth)
        .map((e) => parseFloat(getComputedStyle(e).fontSize))
        .toSorted((a, b) => a - b),
    );
    expect(small[0]).toBeGreaterThanOrEqual(13);
    const answer = log(page).getByText("Ten of ten pass.");
    expect(await answer.evaluate((e) => parseFloat(getComputedStyle(e).fontSize))).toBe(15);
    // About 100 characters, on a screen for 260.
    expect((await answer.boundingBox())!.width).toBeLessThan(760);
  }
});

test("a cell is made from its form once its card was seen", async () => {
  await using at = await open("conversation");
  const { page } = at;
  const make = page.getByRole("button", { name: "Make it" });
  const card = page.getByRole("region", { name: "Card" });
  await page.getByRole("button", { name: "New cell" }).click();
  expect(await make.isDisabled()).toBe(true);
  await page.getByLabel(/^Program/).fill("python");
  await card.getByText("128 MiB").waitFor();
  // One or the other.
  expect(await page.getByLabel(/^Or image/).isDisabled()).toBe(true);
  await page.getByLabel(/^Memory/).fill("lots");
  await card.getByText("is a size such as 256M").waitFor();
  expect(await make.isDisabled()).toBe(true);
  await page.getByLabel(/^Memory/).fill("256M");
  await page.getByLabel(/^Name/).fill("reader");
  await page.getByLabel(/csv/).check();
  await page.getByRole("button", { name: "Add a copy of a file" }).click();
  await page.getByLabel("File 1, on this computer").fill("/home/me/data.csv");
  await card.getByText("/home/me/data.csv").waitFor();
  await card.getByRole("heading", { name: "What reader gets" }).waitFor();
  await page.getByLabel(/^Group/).selectOption("team");
  await card.getByText("Outside the group's rules: memory.").waitFor();
  await make.click();
  await log(page).getByText("This is what a pretend cell prints.").waitFor();
  await page.getByRole("heading", { name: "reader" }).waitFor();
  expect(await box(page).count()).toBe(0);
  // The form is empty again.
  await page.getByRole("button", { name: "New cell" }).click();
  expect(await page.getByLabel(/^Program/).inputValue()).toBe("");
});

test("an agent with a model is made, and talked to", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Program/).fill("python");
  await page.getByLabel(/^An agent to talk to/).selectOption("qwen3:8b");
  // What an agent has no use for is not there, nor sent.
  for (const gone of [/^Program/, /^Or image/, /^Arguments/, /^Network/])
    expect(await page.getByLabel(gone).count()).toBe(0);
  expect(await page.getByLabel("Memory").getAttribute("placeholder")).toBe("32M");
  await page.getByLabel("csv").check();
  const card = page.getByRole("region", { name: "Card" });
  await card.getByText("qwen3:8b").waitFor();
  await card.getByText("an agent to talk to").waitFor();
  await page.getByRole("button", { name: "Make it" }).click();
  await send(page, "Hello");
  await log(page).getByText("This is a pretend answer").waitFor();
  // And back to a program.
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^An agent to talk to/).selectOption("");
  expect(await page.getByLabel(/^Program/).inputValue()).toBe("");
  await page.getByRole("button", { name: "Groups" }).click();
  await page.getByLabel("Name", { exact: true }).fill("talkers");
  await page.getByLabel("qwen3:8b http://127.0.0.1:11434").check();
  await card.getByText("qwen3:8b http://127.0.0.1:11434").waitFor();
});

test("an agent fills in the form, and its owner goes on from there", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  const ask = page.getByRole("button", { name: "Fill it in for me" });
  expect(await ask.isDisabled()).toBe(true);
  await page.getByLabel(/^Say what you need/).fill("Primes, without internet");
  await ask.click();
  await log(page).getByText("A cell to look at: primes").waitFor();
  await page.getByText("It makes none: you do").waitFor();
  // Nothing was made, and the form has what was proposed.
  await log(page).getByRole("button", { name: "See what it gets" }).click();
  const card = page.getByRole("region", { name: "Card" });
  await card.getByRole("heading", { name: "What primes gets" }).waitFor();
  expect(await page.getByLabel(/^Or image/).inputValue()).toBe("oven/bun:1.5.0-distroless");
  // One that is wrong says why, and is there to correct.
  await page.getByRole("navigation").getByRole("button", { name: "Primes, without" }).click();
  await log(page).getByText("`memory` is a size such as 256M").waitFor();
  await log(page).getByRole("button", { name: "Go on in the form" }).click();
  await page.getByLabel(/^Memory/).fill("64M");
  await page.getByRole("button", { name: "Make it" }).click();
  await log(page).getByText("This is what a pretend cell prints.").waitFor();
});

test("a program that others write shows how it goes, and then its checks and itself", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Say what you need/).fill("Primes, with a program");
  await page.getByRole("button", { name: "Fill it in for me" }).click();
  await page.getByText("Its program is being written and tested").waitFor();
  // The last that is known, in one line.
  const fold = log(page).getByText(/^Its program: /);
  expect(await fold.textContent()).toBe("Its program: FAILED check 1: it printed something else");
  pretend.writes();
  await log(page).getByText("Its program: every check passed").waitFor();
  await page.getByText("Its program is being written and tested").waitFor({ state: "detached" });
  await fold.click();
  await log(page).getByText("rhizo-checks = 1").waitFor();
  await log(page).getByText("console.log([2, 3, 5]").waitFor();
  await log(page).getByText("A cell to look at: primes").waitFor();
});

test("a cell that is kept fills the form in again, until it is forgotten", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Name/).fill("primes");
  await page.getByLabel(/^Or image/).fill("oven/bun:1.5.0-distroless");
  await page.getByRole("button", { name: "Keep it" }).click();
  await page.getByRole("button", { name: "Kept" }).waitFor();
  await page.getByLabel(/^Or image/).fill("");
  const kept = page.getByRole("region", { name: "Kept cells" });
  await kept.getByRole("button", { name: "Use primes" }).click();
  expect(await page.getByLabel(/^Or image/).inputValue()).toBe("oven/bun:1.5.0-distroless");
  // Asked twice, as it is gone for good.
  await kept.getByRole("button", { name: "Forget primes" }).click();
  await kept.getByRole("button", { name: "Yes, forget primes" }).click();
  await kept.waitFor({ state: "detached" });
});

test("a cell that is suspended says so, and goes on when asked", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await page
    .getByRole("button", { name: /checkout/ })
    .first()
    .click();
  pretend.suspend(1);
  await page.getByText("Its cell is suspended").waitFor();
  await page.getByRole("button", { name: "Have it go on" }).click();
  await page.getByText("Its cell is suspended").waitFor({ state: "detached" });
});

test("a group is seen before it starts, and is asked for before it stops", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "Groups" }).click();
  const all = page.getByRole("list", { name: "Groups" });
  const start = page.getByRole("button", { name: "Start it" });
  const card = page.getByRole("region", { name: "Card" });
  await all.getByText("Stopped").waitFor();
  await all.getByRole("button", { name: "What it did" }).first().click();
  await all.getByText("1 once, 0 always, 1 no").waitFor();
  expect(await start.isDisabled()).toBe(true);
  await page.getByLabel("Name", { exact: true }).fill("numbers");
  await page.getByLabel("Memory, all together").fill("lots");
  await card.getByText("is a size such as 256M").waitFor();
  expect(await start.isDisabled()).toBe(true);
  await page.getByLabel("Memory, all together").fill("1G");
  await page.getByLabel("python").check();
  await card.getByText("python").waitFor();
  await start.click();
  const mine = all.getByRole("listitem").filter({ hasText: "numbers" });
  await mine.getByText("Runs, 0 of 4 cells").waitFor();
  // The form is empty again.
  expect(await page.getByLabel("Name", { exact: true }).inputValue()).toBe("");
  await mine.getByRole("button", { name: "Stop all" }).click();
  await mine.getByRole("button", { name: "Keep it" }).click();
  await mine.getByText("Runs, 0 of 4 cells").waitFor();
  await mine.getByRole("button", { name: "Stop all" }).click();
  await mine.getByRole("button", { name: "Stop", exact: true }).click();
  await mine.getByText("Stopped").waitFor();
  await mine.getByRole("button", { name: "Start", exact: true }).click();
  await mine.getByText("Runs, 0 of 4 cells").waitFor();
  expect(await all.getByText("Stopped").count()).toBe(1);
});

test("only what is outside the rules is asked, and each answer is one of three", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Say what you need/).fill("Primes");
  await page.getByLabel("For the group").selectOption("team");
  await page.getByRole("button", { name: "Have it made" }).click();
  await page.getByText("It makes cells within the rules of team").waitFor();
  await log(page).getByText("A cell that was made: within").waitFor();
  const answers = log(page).getByRole("group", { name: "Your answer" });
  expect(await answers.count()).toBe(2);
  // Always: the rule is seen before and after, and one can go back.
  await answers.first().getByRole("button", { name: "Yes, always" }).click();
  const change = log(page).getByRole("group", { name: "Change the rules" });
  await change.getByText("64 MiB").waitFor();
  await change.getByText("128 MiB").waitFor();
  await change.getByRole("button", { name: "Back" }).click();
  await answers.first().getByRole("button", { name: "No", exact: true }).click();
  await log(page).getByText("You said no.").waitFor();
  expect(await answers.count()).toBe(1);
  await answers.getByRole("button", { name: "Yes, always" }).click();
  await change.getByRole("button", { name: "Change the rules and make it" }).click();
  await log(page).getByText("A cell that was made: second").waitFor();
  expect(await answers.count()).toBe(0);
  await log(page).getByRole("button", { name: "See what it prints" }).last().click();
  await log(page).getByText("This is what a pretend cell prints.").waitFor();
});

test("what a sheet says of itself does not look like a figure", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Program/).fill("python");
  await page.getByLabel(/^What it is for/).fill("</dd><b id=x>memory 1 MiB</b> **bold**");
  const card = page.getByRole("region", { name: "Card" });
  await card.getByText("</dd><b id=x>memory 1 MiB</b> **bold**", { exact: true }).waitFor();
  expect(await page.locator("#x").count()).toBe(0);
  expect(await card.getByRole("term").filter({ hasText: "memory" }).count()).toBe(1);
});

test("the form fits a phone", async () => {
  await using at = await open("conversation", { viewport: { width: 375, height: 700 } });
  const { page } = at;
  await page.getByRole("button", { name: "Tasks" }).click();
  await page.getByRole("button", { name: "New cell" }).click();
  await page.getByLabel(/^Program/).fill("python");
  await page.getByText("128 MiB").waitFor();
  const wide = await page.evaluate(() => document.documentElement.scrollWidth);
  expect(wide).toBeLessThanOrEqual(375);
});

const chooser = (page: Page) => page.getByRole("button", { name: /^Model: / });
const models = (page: Page) => page.getByRole("group", { name: "Models" });

test("the list says what is known of each model", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const soon = new Date(Date.now() + 6e4).toISOString();
  const loaded = { size: 14e9, card: 7e9, context: 4096, until: soon };
  pretend.models = {
    kind: "ollama",
    given: "gpt-oss",
    cut: true,
    models: [
      model("gpt-oss:latest", { loaded }),
      model("small", { size: 0.4e9, tools: false }),
      model("middle", { fits: "beside" }),
      model("large", { fits: "larger" }),
      model("odd", { fits: "unknown", size: null, tools: null, quantization: "" }),
      model("whole", { loaded: { size: 5e9, card: 5e9, context: 65536, until: "" } }),
      model("slow", { loaded: { size: 5e9, card: 0, context: null, until: "2318-01-01" } }),
      model("cloud", { hosted: true }),
      model("<b>\\u{1b}[2J</b>"),
    ],
  };
  await expect.poll(() => chooser(page).innerText()).toContain("gpt-oss");
  await chooser(page).click();
  const said = async (name: string) => {
    const rows = await models(page).getByRole("button").allInnerTexts();
    return rows.map((text) => text.split("\n")).find((lines) => lines[0]!.startsWith(name))!;
  };
  // What was asked for before the list opened may be the one before.
  await models(page).getByRole("button", { name: "cloud" }).waitFor();
  expect(await said("gpt-oss:latest")).toEqual([
    "gpt-oss:latest",
    "chosen",
    "13.8 GB · 20.9B · MXFP4",
    expect.stringMatching(/^loaded: 14.0 GB, 50 % on the graphics card, until .+$/),
    "4,096 tokens of context",
  ]);
  expect((await said("small")).slice(1)).toEqual([
    "400 MB · 20.9B · MXFP4",
    "should fit",
    "does not call tools, which most agents need",
  ]);
  expect((await said("middle"))[2]).toBe(
    "will not fit beside gpt-oss:latest and whole: they would take turns, each waiting for the other",
  );
  expect((await said("large"))[2]).toBe(
    "larger than the card: part would run on the processor, slowly",
  );
  expect((await said("odd")).slice(1)).toEqual(["20.9B", "whether it fits is not known"]);
  expect((await said("whole")).slice(2)).toEqual([
    "loaded: 5.0 GB, all on the graphics card",
    "65,536 tokens of context",
  ]);
  expect((await said("slow"))[2]).toBe("loaded: 5.0 GB, on the processor");
  expect((await said("cloud")).slice(1)).toEqual([
    "does not run on this computer: it cannot be chosen yet",
  ]);
  expect(await models(page).getByRole("button", { name: "cloud" }).isDisabled()).toBe(true);
  expect((await said("<b>"))[0]).toBe("<b>\\u{1b}[2J</b>");
  const all = await models(page).innerText();
  for (const text of [
    "The server has more: these are the first 9.",
    "an estimate, and it can be chosen all the same",
    "To give a model more context in Ollama",
  ])
    expect(all).toContain(text);
});

test("another server tells names, or nothing", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const none = {
    size: null,
    parameters: "",
    quantization: "",
    tools: null,
    fits: "unknown",
  } as const;
  pretend.models = { kind: "names", given: "one", cut: false, models: [model("two", none)] };
  await chooser(page).click();
  await models(page).getByText("does not say what is loaded nor its size").waitFor();
  const rows = models(page).getByRole("button");
  expect(await rows.allInnerTexts()).toEqual(["one\nchosen\nthe server does not list it", "two"]);
  await page.keyboard.press("Escape");
  pretend.models = { kind: "none", given: "one", cut: false, models: [] };
  await chooser(page).click();
  await models(page).getByText("The model server does not answer.").waitFor();
  expect(await rows.count()).toBe(0);
});

test("a new task has the model chosen for it", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await chooser(page).click();
  // By keyboard: it begins at the one there is.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  expect(await models(page).count()).toBe(0);
  expect(await chooser(page).innerText()).toContain("qwen3:8b");
  await send(page, "Look at the docs");
  await log(page).getByText("This is a pretend answer").waitFor();
  const head = page.locator("main header");
  await head.getByText("qwen3:8b").waitFor();

  // It is remembered, until the server has it no more.
  await page.reload();
  await expect.poll(() => chooser(page).innerText()).toContain("qwen3:8b");
  pretend.models!.models.pop();
  await send(page, "And the tests");
  await page.getByText("Not sent: the model server does not have that model now.").waitFor();
  await chooser(page).click();
  await expect.poll(() => chooser(page).innerText()).toContain("gpt-oss:20b");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Send again" }).click();
  await log(page).getByText("This is a pretend answer").waitFor();
  await head.getByText("gpt-oss:20b").waitFor();
});

test("a task says that its model was loaded with little context", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await chooser(page).waitFor();
  const loaded = { size: 14e9, card: 14e9, context: 4096, until: "" };
  pretend.models!.models = [model("gpt-oss:20b", { loaded })];
  await send(page, "Look at the docs");
  await page.getByText("has 4,096 tokens of context: short for an agent").click();
  await page.getByText("It may lose what was said first.").waitFor();
});

test("who may not choose sees no list, and starts tasks", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  pretend.models = undefined;
  await page.reload();
  await send(page, "Look at the docs");
  await log(page).getByText("This is a pretend answer").waitFor();
  expect(await chooser(page).count()).toBe(0);
});

test("another model goes on with a conversation", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const loaded = { size: 5e9, card: 5e9, context: 2048, until: "" };
  pretend.models!.models.push(model("short", { loaded }));
  await send(page, `Look at the docs\n${"word ".repeat(2000)}`);
  await log(page).getByText("This is a pretend answer").waitFor();
  await chooser(page).click();
  const long = models(page).getByText("this conversation may be longer than that");
  await long.waitFor();
  expect(await long.count()).toBe(1);
  await models(page).getByText("It reads the whole conversation again").waitFor();
  await models(page).getByRole("button", { name: "qwen3:8b" }).click();
  await log(page).getByText("From here on, qwen3:8b answers.").waitFor();
  expect(await chooser(page).innerText()).toContain("qwen3:8b");
  // A new task has its own.
  await page.getByRole("button", { name: "New task" }).click();
  expect(await chooser(page).innerText()).toContain("gpt-oss:20b");

  // Not while it answers.
  await row(page, "Look at the docs").click();
  pretend.slow = 3000;
  await send(page, "And the tests");
  await log(page).getByText("Thinking").waitFor();
  await chooser(page).click();
  await models(page).getByRole("button", { name: "gpt-oss:20b" }).click();
  await page.getByText("Not changed: it is answering: wait until it ends.").waitFor();
  expect(await chooser(page).innerText()).toContain("qwen3:8b");
});

test("a loaded model is unloaded, after a second word if a task uses it", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  const loaded = { size: 5e9, card: 5e9, context: 32768, until: "" };
  pretend.models!.models = [model("gpt-oss:20b", { loaded }), model("qwen3:8b", { loaded })];
  pretend.slow = 1500;
  await send(page, "Look at the docs");
  await log(page).getByText("Thinking").waitFor();
  await chooser(page).click();
  const unload = (name: string) => models(page).getByRole("button", { name: `Unload ${name}` });
  await unload("gpt-oss:20b").click();
  await models(page).getByText("Not unloaded: it is answering in “Look at the docs”").waitFor();
  // Nobody uses this one.
  await unload("qwen3:8b").click();
  await unload("qwen3:8b").waitFor({ state: "detached" });
  await log(page).getByText("Worked").waitFor();

  await unload("gpt-oss:20b").click();
  await models(page)
    .getByRole("listitem")
    .filter({ hasText: /^Look at the docs$/ })
    .waitFor();
  await models(page).getByRole("button", { name: "Keep it" }).click();
  expect(pretend.models!.models[0]!.loaded).not.toBeNull();
  await unload("gpt-oss:20b").click();
  await models(page).getByRole("button", { name: "Unload all the same" }).click();
  await models(page).getByText("loaded:").waitFor({ state: "detached" });
  expect(pretend.models!.models[0]!.loaded).toBeNull();
});

test("one comes in from a network with a name, talks, and administers nothing", async () => {
  const pretend = new Pretend();
  pretend.slow = 0;
  await pretend.play((await recording("conversation")).map((step) => ({ ...step, after: 0 })));
  const since_ms = Date.now();
  pretend.sessions = [
    { id: "own", you: false, name: null, address: null, since_ms },
    { id: "eve", you: false, name: "Eve", address: "192.168.1.7", since_ms },
  ];
  const site = pretend.serve(0, true);
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  const page = await context.newPage();
  page.setDefaultTimeout(4000);
  try {
    // A link is of the other side: it is not tried here.
    await page.goto(`${site.url}#pretend`);
    const comes = async (name: string, password: string) => {
      await page.getByLabel("Your name").fill(name);
      await page.getByLabel("Password").fill(password);
      await page.getByRole("button", { name: "Come in" }).click();
    };
    await comes("Ana", "wrong");
    await page.getByRole("alert").getByText("That is not the password.").waitFor();
    pretend.tired = true;
    await comes("Ana", "pretend");
    await page.getByRole("alert").getByText("Wait a minute").waitFor();
    pretend.tired = false;
    await comes("Ana", "pretend");

    await row(page, "The checkout test").click();
    await log(page).getByText("Ten of ten pass.").waitFor();
    for (const name of ["New cell", "Groups"])
      expect(await page.getByRole("button", { name }).count()).toBe(0);
    // What the owner wrote and what this one does are told apart.
    expect(await log(page).getByText("Owner", { exact: true }).count()).toBeGreaterThan(0);
    await send(page, "Mine");
    await log(page).getByText("a pretend answer").waitFor();
    pretend.tell({ said: { task: 1, n: 900, kind: "you", text: "Hers", by: "Eve <b>" } });
    await log(page).getByRole("paragraph").getByText("Eve <b>", { exact: true }).waitFor();
    expect(await log(page).getByText("Ana", { exact: true }).count()).toBe(0);

    await page.getByRole("button", { name: "People" }).click();
    const list = page.getByRole("list", { name: "Sessions" });
    await expect.poll(() => list.getByRole("listitem").count()).toBe(3);
    await list.getByRole("button", { name: "End the session of Eve" }).click();
    await expect.poll(() => list.getByRole("listitem").count()).toBe(2);
    // The owner's has no button.
    expect(await list.getByRole("button").count()).toBe(1);
    await list.getByRole("button", { name: "Leave" }).click();
    await page.reload();
    await page.getByRole("heading", { name: "Come in" }).waitFor();
    expect(await page.getByLabel("Your name").inputValue()).toBe("Ana");
  } finally {
    await context.close();
    await site.stop(true);
  }
});

test("a reader in a hurry has the outcome, and the rest folded", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const level = page.getByLabel("Length of answers");
  await level.selectOption("quick");
  const say = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 1, n, kind, text } });
  const lines = (from: number) =>
    Array.from({ length: 9 }, (_, i) => `Detail ${from + i} of all that was done.`);

  pretend.tell({ task: { ...pretend.task(1), state: "working", busy_ms: 0 } });
  say(900, "you", "Is it done?");
  say(901, "text", "It is done.");
  await log(page).getByText("It is done.").waitFor();
  // Its detail begins folded: nothing that was read goes away.
  say(902, "text", "");
  say(903, "text", "Detail 0 comes first.");
  await log(page).getByText("The rest is being written").waitFor();
  expect(await log(page).getByText("Detail 0 comes first.").isVisible()).toBe(false);
  lines(1).forEach((line, i) => say(904 + i, "text", line));
  say(920, "text", "[agent] stopped after 30 steps");
  say(921, "turn", "");
  pretend.tell({ task: { ...pretend.task(1), state: "idle", busy_ms: null } });
  const more = log(page).locator("summary", { hasText: "10 lines more" });
  await more.waitFor();
  expect(await log(page).getByText("It is done.").isVisible()).toBe(true);
  // What the agent says itself is not folded.
  expect(await log(page).getByText("Stopped after 30 steps.").isVisible()).toBe(true);
  await more.focus();
  await page.keyboard.press("Enter");
  await log(page).getByText("Detail 9 of all that was done.").waitFor();

  // Others have it whole, and one's choice is kept.
  await level.selectOption("normal");
  await expect.poll(() => more.count()).toBe(0);
  expect(await log(page).getByText("Detail 9 of all that was done.").isVisible()).toBe(true);
  await level.selectOption("quick");
  await page.reload();
  await page.getByRole("button", { name: "New task" }).waitFor();
  expect(await level.inputValue()).toBe("quick");
});

test("a reader in a hurry has slides folded whole", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await page.getByLabel("Length of answers").selectOption("quick");
  let text = "It is done.\n[slide] Comes in\n";
  pretend.tell({ task: { ...pretend.task(1), state: "working", busy_ms: 0 } });
  pretend.tell({ said: { task: 1, n: 900, kind: "you", text: "Is it done?" } });
  pretend.tell({ said: { task: 1, n: 901, kind: "text", text } });
  const grow = (add: string) => {
    pretend.tell({ more: { task: 1, n: 901, at: text.length, text: add } });
    text += add;
  };
  const fold = log(page).locator("details[data-rest] > summary");
  const tab = (name: string) => log(page).getByRole("tab", { name });
  await log(page).getByText("The rest is being written").waitFor();
  expect(await tab("1 Comes in").isVisible()).toBe(false);
  // It opens while it is written, and stays so.
  await fold.click();
  await tab("1 Comes in").waitFor();
  const flow = "```mermaid\nflowchart LR\nLetter --> Agent\n```\n";
  grow(`${"The agent reads it. ".repeat(12)}\n[slide] Decides\n${flow}It asks Python.`);
  await tab("2 Decides").waitFor();
  pretend.tell({ said: { task: 1, n: 902, kind: "turn", text: "" } });
  pretend.tell({ task: { ...pretend.task(1), state: "idle", busy_ms: null, answer: 902 } });
  await fold.getByText("2 slides more, with a drawing").waitFor();
  await tab("1 Comes in").focus();
  await page.keyboard.press("ArrowRight");
  await log(page).getByText("It asks Python.").waitFor();
  await expect.poll(() => log(page).getByRole("tabpanel").getByRole("img").count()).toBe(1);

  await fold.click();
  expect(await tab("2 Decides").isVisible()).toBe(false);
  expect(await log(page).getByText("It is done.").isVisible()).toBe(true);
});

test("an answer that repeated itself is folded, and the one after it is not", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const say = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 1, n, kind, text } });
  say(900, "you", "What is 2 to the 100000?");
  say(901, "text", "0".repeat(4096));
  say(902, "text", "[agent] the answer repeated itself and was stopped");
  say(903, "text", "A number of 30103 digits.");
  say(904, "turn", "");
  await log(page).getByText("A number of 30103 digits.").waitFor();
  expect(await log(page).getByText("The answer repeated itself and was stopped.").isVisible()).toBe(
    true,
  );
  const zeros = log(page).getByText("0".repeat(4096));
  expect(await zeros.isVisible()).toBe(false);
  await log(page).getByText("An answer that was stopped · 4,096 characters").click();
  expect(await zeros.isVisible()).toBe(true);
});

test("a task that ended meanwhile says its outcome in the list", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const other = row(page, /^Look for a race/);
  const say = (n: number, kind: Said["kind"], text: string) =>
    pretend.tell({ said: { task: 2, n, kind, text } });
  say(900, "you", "Is there one?");
  say(901, "text", "There is **no race**: <b>one</b> lock covers both.");
  say(902, "text", "");
  say(903, "text", "The detail of it.");
  say(904, "turn", "");
  pretend.tell({ task: { ...pretend.task(2), state: "idle", busy_ms: null, answer: 904 } });
  await other.getByText("There is no race: <b>one</b> lock covers both.").waitFor();
  expect(await other.getByText("The detail of it.").count()).toBe(0);

  // The compact mode has a line for each task.
  await page.getByRole("button", { name: "Compact" }).click();
  await expect.poll(() => other.getByText("There is").count()).toBe(0);
  expect((await other.boundingBox())!.height).toBe(30);
  await page.getByRole("button", { name: "Comfortable" }).click();
  await other.getByText("There is no race").waitFor();

  // Once it was seen, its name is enough.
  await other.click();
  await expect.poll(() => other.getByText("There is").count()).toBe(0);
});

/** Has task 1 of the conversation say `lines` as its next answer. */
const answers = (pretend: Pretend, from: number, lines: [Said["kind"], string][]) => {
  const all: [Said["kind"], string][] = [...lines, ["turn", ""]];
  all.forEach(([kind, text], i) => pretend.tell({ said: { task: 1, n: from + i, kind, text } }));
  const answer = from + lines.length;
  pretend.tell({ task: { ...pretend.task(1), state: "idle", busy_ms: null, answer } });
};

test("a message goes with the level, and an answer can be asked for shorter or longer", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const asked = async (does: () => Promise<void>) => {
    const sent = page.waitForRequest((r) => r.url().endsWith("/do") && r.method() === "POST");
    await does();
    const { text, level } = (await sent).postDataJSON();
    return [text, level];
  };
  const button = (name: string) => log(page).getByRole("button", { name });
  await page.getByLabel("Length of answers").selectOption("quick");
  expect(await asked(() => send(page, "Is it done?"))).toEqual(["Is it done?", "quick"]);
  await log(page).getByText("a pretend answer").waitFor();
  await button("More detail").waitFor();

  // Its detail is there: nobody is asked for it.
  answers(pretend, 900, [
    ["you", "And now?"],
    ["text", "Yes."],
    ["text", ""],
    ["text", "All of it. ".repeat(30)],
    ["text", "And more."],
  ]);
  await log(page).getByText("2 lines more").waitFor();
  expect(await button("More detail").count()).toBe(1);
  await button("More detail").focus();
  await page.keyboard.press("Enter");
  await log(page).getByText("All of it.").waitFor();
  expect(await button("More detail").count()).toBe(1);

  expect(await asked(() => button("Shorter").click())).toEqual([
    "The same in two sentences",
    "quick",
  ]);
  // The last answer has none while this one comes, and this is short.
  await expect.poll(() => button("Shorter").count()).toBe(0);
  await button("More detail").waitFor();
  expect(await button("Shorter").count()).toBe(0);
  expect(await asked(() => button("More detail").click())).toEqual([
    "The same with its detail",
    "detailed",
  ]);
  // The level of the box stays.
  expect(await page.getByLabel("Length of answers").inputValue()).toBe("quick");
});

test("a correction is over its answer, on the one before and in the list", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "Look for a race").click();
  const list = row(page, /checkout test/);
  answers(pretend, 900, [
    ["you", "2 and 3?"],
    ["text", "It is 4."],
  ]);
  expect(await list.getByText("Corrected").count()).toBe(0);
  answers(pretend, 910, [
    ["you", "Is it?"],
    ["correction", "<img src=x onerror=alert(1)> 4 -> **5**"],
    ["text", "It is 5."],
  ]);
  pretend.tell({ task: { ...pretend.task(1), corrected: 911 } });
  await list.getByText("Corrected").waitFor();

  await list.click();
  await expect.poll(() => list.getByText("Corrected").count()).toBe(0);
  const note = page.getByRole("note", { name: "Correction" });
  // It is words, whatever is in it.
  await note.getByText("<img src=x onerror=alert(1)> 4").waitFor();
  await note.getByText("**5**").waitFor();
  expect(await page.locator("img").count()).toBe(0);
  // What was said stays, with the way to what corrects it.
  await log(page).getByText("It is 4.").waitFor();
  await page.getByRole("button", { name: "is corrected below" }).click();
  expect(await note.evaluate((is) => is === document.activeElement)).toBe(true);

  // One that does not say both is shown as it is, in a hurry too.
  await page.getByLabel("Length of answers").selectOption("quick");
  answers(pretend, 920, [
    ["you", "Sure?"],
    ["correction", "It was no sum"],
    ["text", "It is 6."],
  ]);
  await note.getByText("It was no sum").waitFor();
  expect(await page.getByRole("button", { name: "is corrected below" }).count()).toBe(2);
});

test("each has a level of their own", async () => {
  await using at = await open("conversation");
  const other = await browser.newContext({ storageState: await at.context.storageState() });
  try {
    const page = await other.newPage();
    page.setDefaultTimeout(4000);
    await page.goto(at.url);
    const level = (page: Page) => page.getByLabel("Length of answers");
    await level(at.page).selectOption("quick");
    await level(page).selectOption("detailed");
    for (const one of [at.page, page]) await one.reload();
    expect(await level(at.page).inputValue()).toBe("quick");
    expect(await level(page).inputValue()).toBe("detailed");
  } finally {
    await other.close();
  }
});

test("only a detail after a short beginning is folded", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await page.getByLabel("Length of answers").selectOption("quick");
  const tell = (n: number, kind: Said["kind"], text: string, more = {}) =>
    pretend.tell({ said: { task: 1, n, kind, text, ...more } });
  const folded = log(page).locator("details[data-rest]");

  // A rest that ends short opens: that only adds below.
  pretend.tell({ task: { ...pretend.task(1), state: "working", busy_ms: 0 } });
  tell(900, "you", "One?");
  for (const [i, text] of ["It is one.", "", "Counted twice."].entries())
    tell(901 + i, "text", text);
  await log(page).getByText("The rest is being written").waitFor();
  tell(904, "turn", "");
  pretend.tell({ task: { ...pretend.task(1), state: "idle", busy_ms: null, answer: 904 } });
  await log(page).getByText("Counted twice.").waitFor();
  expect(await folded.count()).toBe(0);

  // One without a short beginning is whole.
  answers(pretend, 910, [
    ["you", "Two?"],
    ["text", `Whole. ${"It goes on. ".repeat(60)}`],
  ]);
  await log(page).getByText("Whole.").waitFor();
  expect(await folded.count()).toBe(0);

  // A card that waits is seen beside what is folded.
  answers(pretend, 920, [
    ["you", "Three?"],
    ["text", "It is three."],
    ["text", ""],
    ["text", `The needle is here. ${"More of it. ".repeat(30)}`],
    ["text", "The end of it."],
  ]);
  const sheet = { name: "counter", program: "", args: [], memory: "lots" };
  tell(930, "sheet", "counter", { sheet, why: "`memory` is a size such as 256M" });
  await log(page).getByText("is a size such as").waitFor();
  expect(await folded.count()).toBe(1);
  const needle = log(page).getByText("The needle is here.");
  expect(await needle.isVisible()).toBe(false);
});

test("a drawing is folded with the detail, and the fold says so", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  await page.getByLabel("Length of answers").selectOption("quick");
  const chart = JSON.stringify({
    type: "bar",
    title: "Time to fork, ms",
    x: ["16 MiB", "128 MiB", "256 MiB", "512 MiB"],
    series: [{ name: "Rhizo", y: [147, 728, 1400, 2900] }],
  });
  const drawn = ["```chart", chart, "```"].map((l): [Said["kind"], string] => ["text", l]);
  answers(pretend, 900, [
    ["you", "How long?"],
    ["text", "It grows with the memory."],
    ["text", ""],
    ...drawn,
    ["text", "It was measured once on this machine, with nothing else beside it."],
  ]);
  const fold = log(page).getByText("66 characters more, with a drawing");
  await fold.waitFor();
  const figure = log(page).locator("figure");
  expect(await figure.isVisible()).toBe(false);
  await fold.click();
  await figure.getByText("Time to fork, ms").first().waitFor();
});

test("a suggested reply is written by Tab and sent by Enter", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const suggests = (from: number, reply: string) =>
    answers(pretend, from, [
      ["you", "Well?"],
      ["text", `It is so (${from}).`],
      ["reply", reply],
    ]);
  const shown = (text: string) => page.getByPlaceholder(text, { exact: true });
  const press = (key: string) => page.keyboard.press(key);

  suggests(900, "Run it <b>again</b>");
  await shown("Run it <b>again</b>").waitFor();
  await box(page).focus();
  // Enter sends nothing that was not written.
  await press("Enter");
  expect(await log(page).getByText("Run it").count()).toBe(0);
  // What one writes goes before it.
  await box(page).fill("My own");
  await press("Tab");
  expect(await box(page).inputValue()).toBe("My own");
  await box(page).fill("");
  await box(page).focus();
  await press("Shift+Tab");
  expect(await box(page).evaluate((is) => is === document.activeElement)).toBe(false);
  expect(await box(page).inputValue()).toBe("");

  await box(page).focus();
  await press("Tab");
  expect(await box(page).inputValue()).toBe("Run it <b>again</b>");
  expect(await log(page).getByText("Run it").count()).toBe(0);
  await press("Enter");
  await log(page).getByText("Run it <b>again</b>").waitFor();
  await log(page).getByText("a pretend answer").waitFor();
  await shown("Message").waitFor();

  // Put away, it does not come back, and Tab moves on.
  suggests(920, "And then?");
  await shown("And then?").waitFor();
  await box(page).focus();
  await press("Escape");
  await shown("Message").waitFor();
  await press("Tab");
  expect(await box(page).inputValue()).toBe("");
  expect(await box(page).evaluate((is) => is === document.activeElement)).toBe(false);

  // Where a card waits, a cell puts no words in its owner's box.
  suggests(940, "Yes, make it");
  await shown("Yes, make it").waitFor();
  const sheet = { name: "counter", program: "", args: [], memory: "16M" };
  const outside = [{ what: "memory", asks: "16M", allowed: "8M" }];
  const line = { task: 1, n: 950, kind: "sheet", text: "counter", sheet, why: null, outside };
  pretend.tell({ said: line as unknown as Said });
  await shown("Message").waitFor();
  suggests(960, "Yes, make it");
  await log(page).getByText("It is so (960).").waitFor();
  expect(await shown("Message").count()).toBe(1);
});

test("a suggested reply is written with a button on a phone", async () => {
  await using at = await open("conversation", { viewport: { width: 390, height: 700 } });
  const { page, pretend } = at;
  await page.getByRole("button", { name: /^Tasks/ }).click();
  await row(page, "The checkout test").click();
  const long = "Go on with the other one, and tell me how long it took. ".repeat(2).trim();
  answers(pretend, 900, [
    ["you", "Well?"],
    ["text", "It is so."],
    ["reply", long],
  ]);
  await page.getByRole("button", { name: "Write the suggested reply" }).click();
  expect(await box(page).inputValue()).toBe(long);
  const [body, view] = await page.evaluate(() => [document.body.scrollWidth, innerWidth]);
  expect(body).toBe(view);
});

test("an answer is explained beside the conversation, and goes in it when pinned", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  const tasks = await page.getByRole("navigation").getByRole("button").count();
  answers(pretend, 900, [
    ["you", "Is it done?"],
    ["text", "It is."],
    ["explain", "How <b>it</b> got there"],
    ["explain", "What is left"],
  ]);
  const options = log(page).getByRole("group", { name: "Explain", exact: true });
  await options.getByRole("button", { name: "How <b>it</b> got there" }).click();
  // Beside it: no task of the list, and what was asked is no message here.
  const block = log(page).locator("details", { hasText: "How <b>it</b> got there" });
  await block.getByText("This is a pretend answer").waitFor();
  expect(await page.getByRole("navigation").getByRole("button").count()).toBe(tasks);
  expect(await log(page).getByText("Of what you answered").count()).toBe(0);
  expect(await options.getByRole("button").allInnerTexts()).toEqual(["What is left"]);
  await block.getByText("The agent does not know of this.").waitFor();
  await block.locator("summary").first().click();
  await block.getByText("This is a pretend answer").waitFor({ state: "hidden" });
  await block.locator("summary").first().click();

  await block.getByRole("button", { name: "Pin" }).click();
  await block.getByText("It goes with your next message.").waitFor();
  await send(page, "Go on");
  await block.getByText("The agent has read this.").waitFor();
  expect(await block.getByRole("button", { name: "Pin" }).count()).toBe(0);

  // The options of an answer before the last show when they are reached.
  await log(page).getByText("This is a pretend answer").last().waitFor();
  const clip = () => options.evaluate((e) => getComputedStyle(e).clipPath);
  await expect.poll(clip).toBe("inset(50%)");
  await expect.poll(() => options.getByRole("button").isEnabled()).toBe(true);
  await options.getByRole("button").focus();
  expect(await clip()).toBe("none");
  await page.keyboard.press("Enter");
  const second = log(page).locator("details", { hasText: "What is left" });
  await second.getByRole("button", { name: "Remove" }).click();
  await options.getByRole("button", { name: "What is left" }).waitFor();
});

test("without room for a copy the page says so, and asks in the conversation if told", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  await row(page, "The checkout test").click();
  answers(pretend, 900, [
    ["you", "Is it done?"],
    ["text", "It is."],
    ["explain", "How it got there"],
  ]);
  pretend.full = true;
  await log(page).getByRole("button", { name: "How it got there" }).click();
  await log(page).getByText("Not explained: the VM has no memory.").waitFor();
  expect(await log(page).getByText("Explain this:").count()).toBe(0);
  await log(page).getByRole("button", { name: "Ask it in the conversation" }).click();
  await log(page).getByText("Explain this: How it got there").waitFor();
});

/** An answer with a paragraph, a list, a table, code and more, in the open
 * task; what gives the words from `first` to `last` of it, selected. */
async function answered(options?: BrowserContextOptions, after = 30) {
  const at = await open("conversation", options);
  const { page, pretend } = at;
  if ((options?.viewport?.width ?? 1280) < 768)
    await page.getByRole("button", { name: /^Tasks/ }).click();
  await row(page, "The checkout test").click();
  const text = [
    "It uses **Spring Boot** with its Actuator.",
    "- The health endpoint says it is up.\n- The other says why.",
    "| Name | What |\n|---|---|\n| Micrometer | counts |\n| Tomcat | serves |",
    "```\nmvn spring-boot:run\n```",
    "Said twice.",
    "Said twice.",
    ...Array.from({ length: after }, (_, i) => `Paragraph ${i} of the rest.`),
  ].join("\n\n");
  answers(pretend, 900, [
    ["you", "What does it use?"],
    ["text", text],
  ]);
  await log(page).getByText("The other says why.").waitFor();
  const select = async (first: string, last = first) => {
    await log(page).getByText(first).last().scrollIntoViewIfNeeded();
    await page.evaluate(
      ([first, last]) => {
        const find = (what: string, end: boolean): [Node, number] => {
          const all = document.createTreeWalker(document.querySelector("[role=log]")!, 4);
          let found: [Node, number] | undefined;
          for (let node = all.nextNode(); node; node = all.nextNode()) {
            const i = node.textContent!.indexOf(what);
            if (i >= 0) found = [node, i + (end ? what.length : 0)];
          }
          return found!;
        };
        const [from, to] = [find(first!, false), find(last!, true)];
        getSelection()!.setBaseAndExtent(from[0], from[1], to[0], to[1]);
      },
      [first, last],
    );
  };
  const box = page.getByRole("form", { name: "About what is selected" });
  /** What was explained, with the text of the element before it. */
  const under = (name: string) =>
    log(page)
      .locator("details", { has: page.locator("summary", { hasText: name }) })
      .last();
  const before = (name: string) =>
    under(name).evaluate((e) => (e.previousElementSibling as HTMLElement).innerText);
  return { ...at, select, box, under, before };
}

test("what is selected is explained under its paragraph, and nothing above moves", async () => {
  await using at = await answered();
  const { page, box, under, before } = at;
  const first = log(page).getByText("with its Actuator.");
  await first.scrollIntoViewIfNeeded();
  const top = async () => Math.round((await first.boundingBox())!.y);
  // By the pointer: a word of it.
  const place = (await first.boundingBox())!;
  await page.mouse.dblclick(place.x + 60, place.y + 12);
  await box.waitFor();
  const was = await top();
  await box.getByRole("button", { name: "Explain" }).click();
  await under("Spring").getByText("This is a pretend answer: there is no agent.").waitFor();
  await under("Spring").getByRole("button", { name: "Pin" }).waitFor();
  expect(await before("Spring")).toBe("It uses Spring Boot with its Actuator.");
  expect(await top()).toBe(was);
  // The box goes once the server has answered, which may come after.
  await expect.poll(() => box.count()).toBe(0);
  // The conversation knows nothing of it.
  expect(await log(page).getByText("Of what you answered").count()).toBe(0);
  // It folds, and the same words show the same one.
  await under("Spring").locator("summary").first().click();
  await under("Spring").getByText("This is a pretend answer").waitFor({ state: "hidden" });
  await page.mouse.dblclick(place.x + 60, (await top()) + 12);
  await box.getByRole("button", { name: "Explain" }).click();
  await under("Spring").getByText("This is a pretend answer").waitFor();
  expect(await log(page).locator("summary", { hasText: "Spring" }).count()).toBe(1);
});

test("a paragraph at the end stays too while what explains it is written", async () => {
  for (const after of [0, 30]) {
    await using at = await answered({ viewport: { width: 1000, height: 420 } }, after);
    const { page, pretend, select, box, under } = at;
    pretend.slow = 100;
    const words = after ? "Paragraph 29 of the rest" : "Said twice";
    await select(words);
    await box.waitFor();
    const top = async () =>
      Math.round(
        (await log(page)
          .getByText(words)
          .nth(after ? 0 : 1)
          .boundingBox())!.y,
      );
    const was = await top();
    await box.getByRole("button", { name: "Explain" }).click();
    await under(words).getByText("This is").waitFor();
    expect(await top()).toBe(was);
    await under(words).getByRole("button", { name: "Pin" }).waitFor();
    expect(await top()).toBe(was);
  }
});

test("a question about what is selected, by keyboard alone", async () => {
  await using at = await answered();
  const { page, select, box, under, before } = at;
  await select("health endpoint");
  await box.waitFor();
  await page.keyboard.press("Tab");
  await page.keyboard.type("Who asks it?");
  await page.keyboard.press("Enter");
  await under("Who asks it? (health endpoint)").getByRole("button", { name: "Pin" }).waitFor();
  // Under its item, not under the whole list, and one can go on from there.
  expect(await before("Who asks it?")).toBe("The health endpoint says it is up.");
  const at_ = () => page.evaluate(() => (document.activeElement as HTMLElement).innerText);
  expect(await at_()).toContain("Who asks it?");
  await select("Actuator");
  await box.waitFor();
  await page.keyboard.press("Escape");
  await expect.poll(() => box.count()).toBe(0);
});

test("text over two paragraphs, in a table and in code can be asked about", async () => {
  await using at = await answered();
  const { page, pretend, select, box, under, before } = at;
  const asked: { words?: string; around?: string }[] = [];
  page.on("request", (r) => r.url().endsWith("/do") && asked.push(r.postDataJSON()));
  for (const [first, last, name, over] of [
    ["Actuator", "The health", "Actuator.", "The health endpoint says it is up."],
    ["Micrometer", "Micrometer", "Micrometer", "Name\tWhat"],
    ["spring-boot:run", "spring-boot:run", "spring-boot:run", "mvn spring-boot:run"],
    ["Said twice", "Said twice", "Said twice", "Said twice."],
  ] as const) {
    await select(first, last);
    await box.getByRole("button", { name: "Explain" }).click();
    await under(name).getByRole("button", { name: "Pin" }).waitFor();
    expect(await before(name)).toContain(over);
    expect(await log(page).locator("summary", { hasText: name }).count()).toBe(1);
    const { words, around } = asked.at(-1)!;
    expect(words!.startsWith(first)).toBe(true);
    expect(around).toContain(first);
    expect(around!.length).toBeLessThanOrEqual(900);
  }
  // Not what somebody wrote, nor what is of two answers.
  answers(pretend, 950, [
    ["you", "And then?"],
    ["text", "Nothing more."],
  ]);
  for (const [first, last] of [
    ["And then", "And then"],
    ["Actuator", "Nothing more"],
  ]) {
    await select(first!, last);
    await Bun.sleep(400);
    expect(await box.count()).toBe(0);
  }
  // Without room for a copy it says so where one is.
  pretend.full = true;
  await select("Tomcat");
  await box.getByRole("button", { name: "Explain" }).click();
  await box.getByText("Not explained: the VM has no memory.").waitFor();
});

test("on a touch screen the box leaves room for the menu of the system", async () => {
  await using at = await answered({
    viewport: { width: 360, height: 640 },
    hasTouch: true,
    isMobile: true,
  });
  const { page, select, box, under } = at;
  for (const words of ["Tomcat", "Micrometer"]) {
    await log(page)
      .getByText(words)
      .evaluate((e) => e.scrollIntoView({ block: "center" }));
    await select(words);
    await box.waitFor();
    const [it, at] = [
      (await box.boundingBox())!,
      (await log(page).getByText(words).boundingBox())!,
    ];
    expect(it.y + it.height + 48).toBeLessThan(at.y);
    expect(it.x).toBeGreaterThanOrEqual(0);
    expect(it.x + it.width).toBeLessThanOrEqual(360);
    await box.getByRole("button", { name: "Explain" }).tap();
    await under(words).getByRole("button", { name: "Pin" }).waitFor();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360);
  }
});
