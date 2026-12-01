import { describe, expect, it } from "vitest";

import { LineSplitter } from "./bridge";
import { restartDelayMs } from "./registry";

describe("restartDelayMs", () => {
  it("backs off exponentially up to a cap", () => {
    expect(restartDelayMs(0, false)).toBe(1000);
    expect(restartDelayMs(3, false)).toBe(8000);
    expect(restartDelayMs(20, false)).toBe(30_000);
    expect(restartDelayMs(20, true)).toBe(120_000);
  });
});

describe("LineSplitter", () => {
  it("keeps partial lines until they complete", () => {
    const splitter = new LineSplitter();
    expect(splitter.push('{"a":1}\n{"b"')).toEqual(['{"a":1}']);
    expect(splitter.push(":2}\n\n")).toEqual(['{"b":2}']);
  });
});
