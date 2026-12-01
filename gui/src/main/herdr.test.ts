import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { resolveHerdrBinary } from "./herdr";

const dirs: string[] = [];
function fakeBinary(dir: string): string {
  mkdirSync(dir, { recursive: true });
  const bin = path.join(dir, "goat-herdr");
  writeFileSync(bin, "#!/bin/sh\n");
  chmodSync(bin, 0o755);
  return bin;
}
function tempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "herdr-resolve-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("resolveHerdrBinary", () => {
  it("prefers GOAT_HERDR_BIN", () => {
    expect(resolveHerdrBinary({ GOAT_HERDR_BIN: "/x/goat-herdr", PATH: "" }, tempDir())).toBe("/x/goat-herdr");
  });

  it("uses PATH before the fallback directories", () => {
    const home = tempDir();
    fakeBinary(path.join(home, ".cargo", "bin"));
    const onPath = fakeBinary(path.join(tempDir(), "bin"));
    expect(resolveHerdrBinary({ PATH: path.dirname(onPath) }, home)).toBe(onPath);
  });

  it("finds a cargo install when PATH is minimal, as for apps opened from Finder", () => {
    const home = tempDir();
    const cargo = fakeBinary(path.join(home, ".cargo", "bin"));
    const found = resolveHerdrBinary({ PATH: "/nonexistent" }, home);
    // A goat-herdr in /usr/local/bin or Homebrew on this machine wins over cargo.
    expect([cargo, "/usr/local/bin/goat-herdr", "/opt/homebrew/bin/goat-herdr"]).toContain(found);
  });
});
