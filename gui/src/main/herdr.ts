import { execFile } from "node:child_process";
import { accessSync, constants } from "node:fs";
import os from "node:os";
import path from "node:path";

/**
 * Finds the goat-herdr binary: `GOAT_HERDR_BIN`, then `goat-herdr` on PATH, then
 * the usual install directories. Apps opened from Finder or a desktop menu get a
 * minimal PATH without /usr/local/bin, Homebrew or cargo.
 * Development builds set `GOAT_HERDR_BIN` to the cargo target directory.
 */
export function resolveHerdrBinary(env: NodeJS.ProcessEnv = process.env, home: string = os.homedir()): string {
  if (env.GOAT_HERDR_BIN) {
    return env.GOAT_HERDR_BIN;
  }
  const dirs = [
    ...(env.PATH ?? "").split(path.delimiter),
    "/usr/local/bin",
    "/opt/homebrew/bin",
    path.join(home, ".cargo", "bin"),
  ];
  for (const dir of dirs) {
    if (!dir) continue;
    const candidate = path.join(dir, "goat-herdr");
    try {
      accessSync(candidate, constants.X_OK);
      return candidate;
    } catch {
      // keep looking
    }
  }
  return "goat-herdr";
}

export interface SavedMachine {
  id: string;
  label: string;
  target: string;
  session: string;
  enabled: boolean;
}

interface RunResult {
  code: number;
  stdout: string;
  stderr: string;
}

function run(bin: string, args: string[], timeoutMs = 120_000): Promise<RunResult> {
  return new Promise((resolve) => {
    const child = execFile(
      bin,
      args,
      { timeout: timeoutMs, maxBuffer: 4 * 1024 * 1024, env: process.env },
      (error, stdout, stderr) => {
        const code = error ? (typeof error.code === "number" ? error.code : 1) : 0;
        resolve({ code, stdout, stderr: stderr || (error && code !== 0 ? error.message : "") });
      },
    );
    // `machine add` asks for approval only on an interactive terminal; never hang on stdin.
    child.stdin?.end();
  });
}

function failure(result: RunResult, action: string): Error {
  const detail = result.stderr.trim() || result.stdout.trim() || `exit code ${result.code}`;
  return new Error(`${action} failed: ${detail}`);
}

/** Thin wrappers over `goat-herdr machine ...`, which the TUI shares. */
export class Machines {
  constructor(private readonly bin: string) {}

  async list(): Promise<SavedMachine[]> {
    const result = await run(this.bin, ["machine", "list", "--json"], 15_000);
    if (result.code !== 0) throw failure(result, "listing machines");
    const rows: unknown = JSON.parse(result.stdout || "[]");
    if (!Array.isArray(rows)) throw new Error("machine list returned unexpected JSON");
    return rows.map((row) => ({
      id: String(row.id),
      label: String(row.label),
      target: String(row.target),
      session: String(row.session),
      enabled: Boolean(row.enabled),
    }));
  }

  async add(target: string, label?: string, session?: string): Promise<void> {
    const args = ["machine", "add", target];
    if (label) args.push("--label", label);
    if (session) args.push("--remote-session", session);
    const result = await run(this.bin, args);
    if (result.code !== 0) throw failure(result, `adding ${target}`);
  }

  async rename(id: string, label: string): Promise<void> {
    const result = await run(this.bin, ["machine", "rename", id, "--label", label], 15_000);
    if (result.code !== 0) throw failure(result, "renaming machine");
  }

  async remove(id: string): Promise<void> {
    const result = await run(this.bin, ["machine", "remove", id], 15_000);
    if (result.code !== 0) throw failure(result, "removing machine");
  }

  async setEnabled(id: string, enabled: boolean): Promise<void> {
    const result = await run(this.bin, ["machine", enabled ? "enable" : "disable", id], 15_000);
    if (result.code !== 0) throw failure(result, enabled ? "enabling machine" : "disabling machine");
  }
}
