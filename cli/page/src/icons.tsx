import { createElement } from "react";
import all from "./icons.json";

const things = all.things as unknown as Record<string, [string, Record<string, string>][]>;
const brands = all.brands as Record<string, { brand: string; path: string }>;

/** Other names that models write, most of them of Font Awesome. */
const ALSO: Record<string, string> = {
  person: "user",
  people: "users",
  team: "users",
  robot: "agent",
  bot: "agent",
  brain: "model",
  ai: "model",
  wrench: "tool",
  tools: "tool",
  hammer: "tool",
  document: "file",
  files: "folder",
  db: "database",
  storage: "disk",
  virtualmachine: "vm",
  monitor: "vm",
  desktop: "computer",
  laptop: "computer",
  mobile: "phone",
  smartphone: "phone",
  cube: "box",
  cell: "box",
  container: "box",
  globe: "web",
  internet: "web",
  browser: "web",
  password: "key",
  security: "shield",
  time: "clock",
  console: "terminal",
  ram: "memory",
  processor: "cpu",
  chat: "message",
  comment: "message",
  email: "mail",
  envelope: "mail",
  gear: "settings",
  cog: "settings",
  error: "warning",
  bolt: "fast",
  postgres: "postgresql",
  node: "nodejs",
  js: "javascript",
  ts: "typescript",
  tux: "linux",
};

const known = (name: string) => {
  const plain = name.toLowerCase().replace(/[^a-z\d]/g, "");
  const its = Object.hasOwn(ALSO, plain) ? ALSO[plain]! : plain;
  return Object.hasOwn(things, its) || Object.hasOwn(brands, its) ? its : undefined;
};

const WRITTEN = /^(?:icon|lucide|logos|mdi|fa[bsrl]?):\s*(?:fa-)?([\w.-]{1,40})\s*/;
/** The names of brands that are no word of a language: `React` is one. */
const BRAND = new RegExp(
  `(?<![\\w-])(${[...Object.values(brands).map((b) => b.brand), "Postgres"]
    .filter((b) => b !== "React")
    .join("|")
    .replaceAll(".", "\\.")})(?![\\w-])`,
  "g",
);

export type Named = { text: string; icon?: string };

/** A name without the icon written before it, and that icon if there is one
 * here. A brand's name brings its own, if it is the only one in it. */
export function named(name: string): Named {
  const written = WRITTEN.exec(name);
  const text = written ? name.slice(written[0].length) || written[1]! : name;
  const found = new Set(text.length <= 60 ? text.match(BRAND)?.map(known) : []);
  const icon = (written && known(written[1]!)) || (found.size === 1 ? [...found][0] : undefined);
  return icon ? { text, icon } : { text };
}

/** `name` drawn, `size` wide and high; at a place within another drawing if
 * it has one. It says nothing that the name beside it does not. */
export function Icon({
  name,
  size,
  className,
  ...at
}: {
  name: string;
  size: number;
  className?: string;
  x?: number;
  y?: number;
}) {
  const brand = brands[name];
  return (
    <svg aria-hidden width={size} height={size} viewBox="0 0 24 24" className={className} {...at}>
      {brand ? (
        <path d={brand.path} fill="currentColor" />
      ) : (
        <g
          fill="none"
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        >
          {things[name]!.map(([tag, its], key) => createElement(tag, { key, ...its }))}
        </g>
      )}
    </svg>
  );
}
