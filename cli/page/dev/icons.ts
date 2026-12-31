/** Writes `src/icons.json`, the icons of figures and diagrams, and their
 * notices, from the packages they come from: `bun dev/icons.ts`. They are kept
 * here, as the packages are 67 MB and what is taken of them some KB. */

import { $ } from "bun";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

const LUCIDE = "1.98.0";
const SIMPLE = "16.42.0";

/** By the name that is written, that of Lucide's. */
const THINGS: Record<string, string> = {
  user: "user",
  users: "users",
  agent: "bot",
  model: "brain",
  tool: "wrench",
  file: "file",
  folder: "folder",
  database: "database",
  server: "server",
  vm: "monitor",
  computer: "laptop",
  phone: "smartphone",
  box: "box",
  package: "package",
  image: "image",
  web: "globe",
  network: "network",
  cloud: "cloud",
  lock: "lock",
  key: "key",
  shield: "shield",
  clock: "clock",
  calendar: "calendar",
  terminal: "terminal",
  code: "code",
  memory: "memory-stick",
  cpu: "cpu",
  disk: "hard-drive",
  message: "message-square",
  mail: "mail",
  search: "search",
  settings: "settings",
  chart: "chart-column",
  book: "book",
  money: "coins",
  home: "house",
  warning: "triangle-alert",
  bug: "bug",
  download: "download",
  upload: "upload",
  trash: "trash",
  fast: "zap",
};
/** Those whose name is also how their owners write it. */
const BRANDS = [
  "Python",
  "Bun",
  "Node.js",
  "Docker",
  "PostgreSQL",
  "Redis",
  "Ollama",
  "SQLite",
  "Git",
  "GitHub",
  "Claude",
  "Linux",
  "NVIDIA",
  "TypeScript",
  "JavaScript",
  "React",
];

const at = await mkdtemp(join(tmpdir(), "icons-"));
const fetched = async (name: string, version: string) => {
  const from = `https://registry.npmjs.org/${name}/-/${name}-${version}.tgz`;
  await Bun.write(join(at, `${name}.tgz`), await fetch(from));
  await $`mkdir ${name} && tar xzf ${name}.tgz -C ${name}`.cwd(at);
  return join(at, name, "package");
};
const lucide = await fetched("lucide-static", LUCIDE);
const simple = await fetched("simple-icons", SIMPLE);

type Shape = [tag: string, attributes: Record<string, string>];
const things = await Promise.all(
  Object.entries(THINGS).map(async ([name, its]) => {
    const svg = await Bun.file(`${lucide}/icons/${its}.svg`).text();
    const inside = svg.slice(svg.indexOf(">", svg.indexOf("<svg")) + 1, svg.indexOf("</svg>"));
    const shapes = [...inside.matchAll(/<([a-z]+) ([^>]*?)\s*\/>/g)].map(([, tag, all]): Shape => [
      tag!,
      Object.fromEntries([...all!.matchAll(/([a-z\d]+)="([^"]*)"/g)].map(([, a, b]) => [a!, b!])),
    ]);
    if (!shapes.length) throw new Error(`Lucide has no ${its}`);
    return [name, shapes] as const;
  }),
);
const brands = await Promise.all(
  BRANDS.map(async (brand) => {
    const name = brand.toLowerCase();
    const svg = await Bun.file(`${simple}/icons/${name.replace(".", "dot")}.svg`).text();
    return [name.replace(".", ""), { brand, path: / d="([^"]+)"/.exec(svg)![1]! }] as const;
  }),
);
await Bun.write(
  "src/icons.json",
  `${JSON.stringify({ things: Object.fromEntries(things), brands: Object.fromEntries(brands) })}\n`,
);
const text = async (from: string) => (await Bun.file(`${from}/LICENSE`).text()).trim();
await Bun.write(
  "icons.txt",
  `== Icons of Lucide ${LUCIDE} (ISC)

${await text(lucide)}

== Logos from Simple Icons ${SIMPLE} (CC0-1.0)

${BRANDS.join(", ")}. The logo of Git is by Jason Long (CC-BY-3.0,
https://git-scm.com/community/logos). Each is a mark of its owner, is shown only
where its name is, and says nothing of who made or backs this page.
`,
);
await rm(at, { recursive: true });
