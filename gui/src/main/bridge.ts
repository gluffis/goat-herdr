import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import { EventEmitter } from "node:events";
import os from "node:os";

import type { BridgeCommand, BridgeMessage, EndpointKey, Geometry } from "../shared/protocol";

/** Splits a byte stream into complete lines, keeping the partial tail. */
export class LineSplitter {
  private buffer = "";

  push(chunk: string): string[] {
    this.buffer += chunk;
    const lines = this.buffer.split("\n");
    this.buffer = lines.pop() ?? "";
    return lines.filter((line) => line.length > 0);
  }
}

export interface BridgeEvents {
  message: [BridgeMessage];
  exit: [code: number | null, stderrTail: string];
}

/** One `goat-herdr gui-bridge` child process connected to one endpoint. */
export class BridgeProcess extends EventEmitter<BridgeEvents> {
  private child: ChildProcessWithoutNullStreams | null;
  private stderrTail: string[] = [];

  constructor(bin: string, endpoint: EndpointKey, geometry: Geometry) {
    super();
    const args = [
      "gui-bridge",
      "--endpoint",
      endpoint,
      "--cols",
      String(geometry.cols),
      "--rows",
      String(geometry.rows),
      "--cell-width",
      String(geometry.cell_width_px),
      "--cell-height",
      String(geometry.cell_height_px),
    ];
    // An app opened from Finder or a desktop menu starts in "/"; a local server
    // the bridge starts opens its first workspace in this directory.
    const cwd = process.cwd() === "/" ? os.homedir() : undefined;
    const child = spawn(bin, args, { stdio: ["pipe", "pipe", "pipe"], env: process.env, cwd });
    this.child = child;
    const stdout = new LineSplitter();
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      for (const line of stdout.push(chunk)) {
        let message: BridgeMessage;
        try {
          message = JSON.parse(line) as BridgeMessage;
        } catch {
          continue;
        }
        this.emit("message", message);
      }
    });
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk: string) => {
      this.stderrTail.push(...chunk.split("\n").filter(Boolean));
      this.stderrTail = this.stderrTail.slice(-10);
    });
    child.stdin.on("error", () => {
      // The bridge exited; the exit handler reports it.
    });
    child.on("error", (error) => {
      this.stderrTail.push(error.message);
    });
    child.on("close", (code) => {
      this.child = null;
      this.emit("exit", code, this.stderrTail.join("\n"));
    });
  }

  get running(): boolean {
    return this.child !== null;
  }

  send(command: BridgeCommand): void {
    if (!this.child || this.child.stdin.destroyed) return;
    this.child.stdin.write(`${JSON.stringify(command)}\n`);
  }

  stop(): void {
    if (!this.child) return;
    this.send({ type: "shutdown" });
    this.child.stdin.end();
    const child = this.child;
    setTimeout(() => {
      if (child.exitCode === null) child.kill();
    }, 2000).unref();
  }
}
