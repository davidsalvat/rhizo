import { expect, test } from "bun:test";
import { renderToStaticMarkup } from "react-dom/server";
import all from "./icons.json";
import { Icon, named } from "./icons.tsx";

test("an icon is written before a name, as models write it", () => {
  for (const [written, text, icon] of [
    ["icon:server The host", "The host", "server"],
    ["fa:fa-user You", "You", "user"],
    ["fab:fa-node-js App", "App", "nodejs"],
    ["fab:fa-node.js App", "App", "nodejs"],
    ["icon: robot Agent", "Agent", "agent"],
    ["icon:Virtual-Machine VM", "VM", "vm"],
    ["icon:key", "key", "key"],
    ["icon:unicorn Horn", "Horn", undefined],
    ["icon:constructor A", "A", undefined],
    ["icon:python Server", "Server", "python"],
    ["Not icon:key first", "Not icon:key first", undefined],
  ] as const)
    expect([written, named(written)]).toEqual([written, icon ? { text, icon } : { text }]);
});

test("a brand's name brings its logo, if it is the only one", () => {
  for (const [name, icon] of [
    ["Python en otra cell", "python"],
    ["La base (PostgreSQL)", "postgresql"],
    ["Postgres", "postgresql"],
    ["GitHub", "github"],
    ["Node.js 24", "nodejs"],
    ["Python or Bun?", undefined],
    ["React to it", undefined],
    ["a python in the grass", undefined],
    ["Pythonic", undefined],
    ["icon:key Python", "key"],
    [`Python ${"a".repeat(60)}`, undefined],
  ] as const)
    expect([name, named(name).icon]).toEqual([name, icon]);
});

test("each icon is drawn from shapes alone", () => {
  for (const name of [...Object.keys(all.things), ...Object.keys(all.brands)]) {
    const drawn = renderToStaticMarkup(<Icon name={name} size={16} />);
    expect(drawn).toMatch(
      /^<svg aria-hidden="true"[^>]*>(<g [^>]*>)?(<[a-z]+ [^<>]*><\/[a-z]+>)+(<\/g>)?<\/svg>$/,
    );
    expect(drawn).not.toMatch(/href|style|script| on/);
  }
});
