// The whole page in a real browser, with the pretend server (task 3.3 of
// `add-web-chat`).

import { afterAll, beforeAll, expect, test } from "bun:test";
import { type Browser, chromium, type Page } from "playwright";
import { Pretend, recording } from "./serve.ts";

let browser: Browser;
beforeAll(async () => {
  browser = await chromium.launch();
});
afterAll(() => browser.close());

/** A page that entered, on a server that has played recording `name`. */
async function open(name: string) {
  const pretend = new Pretend();
  pretend.slow = 0;
  await pretend.play((await recording(name)).map((step) => ({ ...step, after: 0 })));
  const site = pretend.serve(0);
  const context = await browser.newContext();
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
