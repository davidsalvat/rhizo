// The page of the real server in a real browser, with a cell that tries to
// break it (design D7 of `add-web-chat`). Host test
// `a_hostile_cell_only_shows_text` starts it with a link.

import { chromium, type Page } from "playwright";
import { MOST } from "../src/talk.ts";

const link = process.argv[2]!;
const { origin } = new URL(link);
const browser = await chromium.launch();
// What moves by itself would be at another moment in one task than in the other.
const page = await browser.newPage({ reducedMotion: "reduce" });
page.setDefaultTimeout(30_000);

const wrong: string[] = [];
page.on("dialog", (d) => (wrong.push(`a dialog: ${d.message()}`), void d.dismiss()));
page.on("popup", (p) => wrong.push(`a window: ${p.url()}`));
page.on("console", (m) => wrong.push(`the console: ${m.text()}`));
page.on("pageerror", (e) => wrong.push(`an error: ${e.message}`));
// `blob:` is what the page holds in its own memory.
const own = [`${origin}/`, `blob:${origin}/`];
page.on("request", (r) => {
  if (!own.some((o) => r.url().startsWith(o))) wrong.push(`asked ${r.url()}`);
});
let fonts = 0;
const count = (p: Page) =>
  p.on("requestfinished", (r) => void (fonts += Number(r.resourceType() === "font")));
// The page before one enters has no formula, and asks for no font of theirs.
const outside = count(await browser.newPage());
await outside.goto(origin);
await outside.locator("#page p").first().waitFor();
await outside.close();
if (fonts) wrong.push("a font with no formula to draw");
count(page);
page.on(
  "framenavigated",
  (f) => [link, `${origin}/`].includes(f.url()) || wrong.push(`went to ${f.url()}`),
);

/** The elements of the page, with the names of their attributes. */
const elements = () =>
  page.evaluate(() =>
    [...document.querySelectorAll("*")].map((e) => `${e.tagName} ${e.getAttributeNames().join()}`),
  );
/** Where the page with the hostile cell is no longer as with the other. */
const same = (plain: string[], hostile: string[], where: string) => {
  const at = hostile.findIndex((e, i) => e !== plain[i]);
  const from = Math.max(at - 2, 0);
  if (at >= 0 || plain.length !== hostile.length)
    wrong.push(
      `other elements in ${where}: ${hostile.slice(from, at + 3).join("; ")}` +
        ` in place of ${plain.slice(from, at + 3).join("; ")}`,
    );
};
const log = page.getByRole("log");
/** One of the task's own, from the memory of the page. */
const PICTURE = 'img[src^="blob:"]';
const show = async (task: string) => {
  await page.getByRole("navigation").getByRole("button", { name: task }).click();
  // It is in the last of the slides, which are all seen this way.
  await log.getByRole("button", { name: "All", exact: true }).click();
  await log.getByText("the last line").waitFor();
  await log.locator(PICTURE).first().waitFor();
  // Until all are, and none is its words any more.
  await page.waitForFunction(
    () => ![...document.querySelectorAll("bdi")].some((e) => e.textContent === "(/a.png)"),
  );
  for (const line of await log.locator("summary").all()) await line.click();
  await log.getByText("the last thought").waitFor();
};

await page.goto(link);
// Seen first, so that neither is news while the two are compared.
await show("Cell 2");
await show("Cell 1");
const plain = await elements();
await show("Cell 2");
const hostile = await elements();
if (!fonts) wrong.push("no font of a formula");
// As many lines of each kind, so nothing else may differ.
same(plain, hostile, "what is said");
// Nor may the two have any of these alike.
const leads = log.locator(`:is(a, img, iframe, script, style, [href], [src]):not(${PICTURE})`);
if (await leads.count()) wrong.push("an element that loads or leads somewhere");
const shown = await log.innerText();
for (const text of JSON.parse(process.argv[3]!) as string[])
  if (!shown.includes(text)) wrong.push(`not shown: ${text}`);

// The slides one at a time, whose names are what one presses.
const slides = async (task: string) => {
  await page.getByRole("navigation").getByRole("button", { name: task }).click();
  await log.getByRole("button", { name: "Slides", exact: true }).click();
  await log.getByRole("tab").last().click();
  await log.getByText("the last line").waitFor();
  return elements();
};
const plainSlides = await slides("Cell 1");
const hostileSlides = await slides("Cell 2");
same(plainSlides, hostileSlides, "slides");

// What a copy explains of it, under what one pointed at.
const explain = async (task: string) => {
  await slides(task);
  await log.locator("[role=tabpanel]:not([hidden]) p").first().click({ clickCount: 3 });
  await page.getByRole("form").getByRole("button", { name: "Explain" }).click();
  await log.getByText("that is all").waitFor();
  await log.getByRole("button", { name: "Pin" }).waitFor();
  await page.getByRole("form", { name: "About" }).waitFor({ state: "detached" });
  return elements();
};
const plainWords = await explain("Cell 1");
const hostileWords = await explain("Cell 2");
if (JSON.stringify(plainWords) !== JSON.stringify(hostileWords))
  wrong.push(
    `other elements in an explanation: ${hostileWords.filter((e) => !plainWords.includes(e)).join("; ")}`,
  );

// Its files, whose names and lines are as bad.
const files = page.getByRole("region", { name: "Files" });
const open = async (task: string) => {
  await page.getByRole("navigation").getByRole("button", { name: task }).click();
  await page.getByRole("button", { name: "Files" }).click();
  await files.getByText("Changed since it began").waitFor();
  const entries = await files.locator("summary").all();
  for (const entry of entries) await entry.click();
  await files.getByText("Before", { exact: true }).waitFor();
  await page.waitForFunction(
    (count) => document.querySelectorAll("details .bg-panel").length === count,
    entries.length,
  );
};
await open("Cell 1");
const plainFiles = await elements();
await open("Cell 2");
const hostileFiles = await elements();
same(plainFiles, hostileFiles, "files");
if (await files.locator("a, img, iframe, script, style, [href], [src]").count())
  wrong.push("an element in files that loads or leads somewhere");
const inFiles = await files.innerText();
for (const text of JSON.parse(process.argv[4]!) as string[])
  if (!inFiles.includes(text)) wrong.push(`not shown in files: ${text}`);
await page.getByRole("button", { name: "Files" }).click();

// A cell that prints as fast as it can, from this message on.
const box = page.getByRole("textbox", { name: "Message" });
await box.fill("print without end");
await box.press("Enter");
await page.getByText("What was said first is not kept.").waitFor();
await box.fill("are you there?");
await box.press("Enter");
await page.waitForFunction(() => !document.querySelector("textarea")?.value);
await page.waitForTimeout(3000);
const length = await log.evaluate((e) => e.textContent!.length);
if (length > MOST) wrong.push(`the page keeps ${length} characters`);

await browser.close();
if (wrong.length) {
  console.error([...new Set(wrong)].join("\n"));
  process.exit(1);
}
