// Builds the page into `dist/`, which is committed and is all `rhizo` has of
// it (design D10 of `add-web-chat`). The same sources give the same bytes.

import { rm } from "node:fs/promises";
import tailwind from "bun-plugin-tailwind";

process.chdir(import.meta.dir);
await rm("dist", { recursive: true, force: true });
const built = await Bun.build({
  entrypoints: ["index.html"],
  outdir: "dist",
  minify: true,
  metafile: true,
  // Names that stay the same: `cli/src/web.rs` has them.
  naming: { entry: "[name].[ext]", chunk: "page.[ext]", asset: "[name].[ext]" },
  define: { "process.env.NODE_ENV": '"production"' },
  plugins: [tailwind],
});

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
await Bun.write("dist/licences.txt", notices);
