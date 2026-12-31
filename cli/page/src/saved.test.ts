import { expect, test } from "bun:test";
import { named, table } from "./saved.ts";

test("a file has the name of its chart, and none that leads elsewhere", () => {
  expect(named("Visitas por hora", "csv")).toBe("Visitas por hora.csv");
  expect(named("../../.bashrc", "png")).toBe("bashrc.png");
  expect(named("a/b\\\\c:\u202egnp", "png")).toBe("a b c gnp.png");
  expect(named("<>", "png")).toBe("chart.png");
  expect(named("a".repeat(300), "png")).toHaveLength(64);
});

test("values are a table that a spreadsheet reads as they are", () => {
  expect(
    table([
      ["", "Cold, ms"],
      ['The "A"', 12.5],
      ["b\nc", null],
      ["d", -3],
    ]),
  ).toBe(',"Cold, ms"\r\n"The ""A""",12.5\r\n"b\nc",\r\nd,-3\r\n');
  // Text of a model is no formula.
  for (const text of ["=1+1", "+1", "-1", "@a", "\t=1"])
    expect(table([[text]]).replace('"', "")[0]).toBe("'");
});
