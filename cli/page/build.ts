// Builds the page into `dist/`, which is committed and is all `rhizo` has of
// it (design D10 of `add-web-chat`). The same sources give the same bytes.

import { rm } from "node:fs/promises";
import tailwind from "bun-plugin-tailwind";
import type { BunPlugin } from "bun";

process.chdir(import.meta.dir);
// The fonts of formulas are files of their own, in the one format that every
// browser of today reads: one is fetched when a formula needs it.
const FONT = /url\(fonts\/([\w-]+\.woff2)\) format\("woff2"\)[^;}]*/g;
const KATEX = "node_modules/katex/dist";
const fonts: BunPlugin = {
  name: "fonts",
  setup(build) {
    build.onLoad({ filter: /katex\.min\.css$/ }, async ({ path }) => ({
      loader: "css",
      contents: (await Bun.file(path).text()).replaceAll(FONT, 'url(/$1) format("woff2")'),
    }));
  },
};

await rm("dist", { recursive: true, force: true });
const built = await Bun.build({
  entrypoints: ["index.html"],
  outdir: "dist",
  minify: true,
  metafile: true,
  // Names that stay the same: `cli/src/web.rs` has them.
  naming: { entry: "[name].[ext]", chunk: "page.[ext]", asset: "[name].[ext]" },
  define: { "process.env.NODE_ENV": '"production"' },
  external: ["/*.woff2"],
  plugins: [tailwind, fonts],
});
const style = await Bun.file(`${KATEX}/katex.min.css`).text();
for (const [, name] of style.matchAll(FONT))
  await Bun.write(`dist/${name}`, Bun.file(`${KATEX}/fonts/${name}`));

// The notices of the code of others in what was built.
// Tailwind's style sheet comes through its plugin, which names it nowhere.
const packages = new Set(
  ["tailwindcss"].concat(
    Object.keys(built.metafile!.inputs).flatMap(
      (path) => path.match(/node_modules\/((?:@[^/]+\/)?[^/]+)\//)?.[1] ?? [],
    ),
  ),
);
let notices = "The page of `rhizo web` holds code of these packages.\n";
for (const name of [...packages].sort()) {
  const { version, license } = await Bun.file(`node_modules/${name}/package.json`).json();
  const text = await Bun.file(`node_modules/${name}/LICENSE`).text();
  notices += `\n== ${name} ${version} (${license})\n\n${text.trim()}\n`;
}
// They say so of themselves; the package has no text of it.
notices += `\n== The fonts KaTeX_*.woff2 (OFL-1.1)\n\n${await Bun.file("ofl.txt").text()}`;
notices += `\n${await Bun.file("icons.txt").text()}`;
await Bun.write("dist/licences.txt", notices);
