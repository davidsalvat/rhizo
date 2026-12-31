// The whole page in a real browser, with the pretend server (task 3.3 of
// `add-web-chat`).

import { afterAll, beforeAll, expect, test } from "bun:test";
import { type Browser, type BrowserContextOptions, chromium, type Page } from "playwright";
import { Pretend, recording } from "./serve.ts";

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

test("a slow conversation has a shape, and what is sent shows at once", async () => {
  await using at = await open("conversation");
  const { page, pretend } = at;
  let arrive = () => {};
  pretend.held = new Promise((next) => (arrive = next));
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
    await reach("Worked 3.5 s");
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
<<<<<<< 034c3060311c79314903d5538241a1848ddc55a6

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

test("a group is seen before it starts, and is asked for before it stops", async () => {
  await using at = await open("conversation");
  const { page } = at;
  await page.getByRole("button", { name: "Groups" }).click();
  const all = page.getByRole("list", { name: "Groups" });
  const start = page.getByRole("button", { name: "Start it" });
  const card = page.getByRole("region", { name: "Card" });
  await all.getByText("Stopped").waitFor();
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
=======
>>>>>>> f97d5e3fcb00200863ee94085a0ce7e1904f987d
