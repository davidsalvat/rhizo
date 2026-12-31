/** The JSON of a drawing as a model wrote it, with what it left open at its end
 * closed, and a comma before an end taken away: small models lose count of the
 * brackets. It throws a `SyntaxError` as `JSON.parse` does. */
export function parsed(text: string): ReturnType<typeof JSON.parse> {
  try {
    return JSON.parse(text);
  } catch (why) {
    // A number may have been cut in its middle.
    if (!/["\]}]\s*$/.test(text)) throw why;
    const open: string[] = [];
    let mended = "";
    // A text, or one sign.
    for (const [part] of text.matchAll(/"(?:[^"\\]|\\.)*"|[^]/g)) {
      if (part === "{") open.push("}");
      if (part === "[") open.push("]");
      if (part === "}" || part === "]") {
        mended = mended.replace(/,\s*$/, "");
        // What it closes beyond its own was left open.
        if (!open.includes(part)) throw why;
        while (open.at(-1) !== part) mended += open.pop()!;
        open.pop();
      }
      mended += part;
    }
    return JSON.parse(mended + open.reverse().join(""));
  }
}
