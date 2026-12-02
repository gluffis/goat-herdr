import { describe, expect, it } from "vitest";

import { renamedLabel } from "./rename";

describe("renamedLabel", () => {
  it("returns the trimmed new label", () => {
    expect(renamedLabel("  build  ", "1")).toBe("build");
  });

  it("ignores empty and whitespace-only input", () => {
    expect(renamedLabel("", "build")).toBeNull();
    expect(renamedLabel("   ", "build")).toBeNull();
  });

  it("ignores an unchanged label", () => {
    expect(renamedLabel("build ", "build")).toBeNull();
  });
});
