/** Files that the page gives its reader: the values and the picture of a chart,
 * and a picture that a task made. */

/** Has the browser keep `blob` as a file called `name`. */
export function save(blob: Blob, name: string) {
  const to = document.createElement("a");
  to.href = URL.createObjectURL(blob);
  to.download = name;
  to.click();
  // The browser reads it after this returns.
  setTimeout(() => URL.revokeObjectURL(to.href), 60_000);
}

/** `title` as the name of a file, without what a system gives a meaning to. */
export function named(title: string, kind: string): string {
  const plain = title.replace(/[^\p{L}\p{N}]+/gu, " ").trim();
  return `${[...plain].slice(0, 60).join("") || "chart"}.${kind}`;
}

/** One value of a table in a file. One that a spreadsheet would take for a
 * formula is made text. */
function cell(of: string | number | null): string {
  if (typeof of !== "string") return of === null ? "" : String(of);
  const text = /^[=+\-@\t\r]/.test(of) ? `'${of}` : of;
  return /[",\n\r]/.test(text) ? `"${text.replaceAll('"', '""')}"` : text;
}

export const table = (rows: (string | number | null)[][]) =>
  rows.map((row) => `${row.map(cell).join(",")}\r\n`).join("");

const STYLES = [
  "fill",
  "stroke",
  "stroke-width",
  "paint-order",
  "fill-opacity",
  "font-size",
  "font-weight",
];

/** `svg` as it is seen now, on `ground`, twice as large. */
export async function picture(svg: SVGSVGElement, ground: string): Promise<Blob> {
  const copy = svg.cloneNode(true) as SVGSVGElement;
  const from = svg.querySelectorAll("*");
  copy.querySelectorAll<SVGElement>("*").forEach((to, i) => {
    const is = getComputedStyle(from[i]!);
    for (const style of STYLES) to.setAttribute(style, is.getPropertyValue(style));
  });
  copy.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  copy.setAttribute("font-family", "Inter, system-ui, sans-serif");
  const { width, height } = svg.getBoundingClientRect();
  const text = new XMLSerializer().serializeToString(copy);
  const at = URL.createObjectURL(new Blob([text], { type: "image/svg+xml" }));
  try {
    const image = new Image(width, height);
    image.src = at;
    await image.decode();
    const canvas = document.createElement("canvas");
    [canvas.width, canvas.height] = [width * 2, height * 2];
    const on = canvas.getContext("2d")!;
    on.fillStyle = ground;
    on.fillRect(0, 0, canvas.width, canvas.height);
    on.drawImage(image, 0, 0, canvas.width, canvas.height);
    return await new Promise((done, not) =>
      canvas.toBlob((blob) => (blob ? done(blob) : not(new Error("too large")))),
    );
  } finally {
    URL.revokeObjectURL(at);
  }
}
