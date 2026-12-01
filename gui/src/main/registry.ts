import type {
  ApiResponse,
  BridgeCommand,
  BridgeMessage,
  EndpointKey,
  Geometry,
  ServerInfo,
  ServerStatus,
} from "../shared/protocol";
import { LOCAL_ENDPOINT } from "../shared/protocol";
import { BridgeProcess } from "./bridge";
import type { Machines, SavedMachine } from "./herdr";

/** Exit code `gui-bridge` uses for bad arguments; restarting cannot help. */
const EXIT_USAGE = 2;
const REQUEST_TIMEOUT_MS = 30_000;

/** Delay before restarting a bridge after `attempts` consecutive failures. */
export function restartDelayMs(attempts: number, needsAttention: boolean): number {
  const cap = needsAttention ? 120_000 : 30_000;
  return Math.min(cap, 1000 * 2 ** Math.min(attempts, 10));
}

interface PendingRequest {
  resolve: (response: ApiResponse) => void;
  timer: NodeJS.Timeout;
}

interface Server {
  info: ServerInfo;
  bridge: BridgeProcess | null;
  attempts: number;
  restartTimer: NodeJS.Timeout | null;
  pending: Map<string, PendingRequest>;
}

export interface RegistryHooks {
  serversChanged(servers: ServerInfo[]): void;
  bridgeMessage(endpoint: EndpointKey, message: BridgeMessage): void;
}

/**
 * Keeps one `gui-bridge` process per enabled server. Every server stays connected
 * so status and notifications keep arriving; only the active one streams surfaces.
 */
export class ServerRegistry {
  private readonly servers = new Map<EndpointKey, Server>();
  private active: EndpointKey = LOCAL_ENDPOINT;
  private geometry: Geometry = { cols: 100, rows: 30, cell_width_px: 8, cell_height_px: 17 };
  private nextRequestId = 1;
  private disposed = false;

  constructor(
    private readonly bin: string,
    private readonly machines: Machines,
    private readonly hooks: RegistryHooks,
  ) {
    this.servers.set(LOCAL_ENDPOINT, this.newServer({
      key: LOCAL_ENDPOINT,
      kind: "local",
      label: "Local",
      enabled: true,
      status: "connecting",
    }));
  }

  list(): ServerInfo[] {
    return [...this.servers.values()].map((server) => ({ ...server.info }));
  }

  get activeEndpoint(): EndpointKey {
    return this.active;
  }

  label(endpoint: EndpointKey): string {
    return this.servers.get(endpoint)?.info.label ?? endpoint;
  }

  /** Re-reads saved machines and starts, restarts, or stops bridges to match. */
  async reload(): Promise<void> {
    let machines: SavedMachine[] | null = null;
    let listError: string | undefined;
    try {
      machines = await this.machines.list();
    } catch (error) {
      listError = error instanceof Error ? error.message : String(error);
    }
    if (machines) {
      const keep = new Set<EndpointKey>([LOCAL_ENDPOINT]);
      for (const machine of machines) {
        const key = `ssh:${machine.id}`;
        keep.add(key);
        const existing = this.servers.get(key);
        if (!existing) {
          this.servers.set(key, this.newServer({
            key,
            kind: "ssh",
            label: machine.label,
            target: machine.target,
            session: machine.session,
            enabled: machine.enabled,
            status: machine.enabled ? "connecting" : "disabled",
          }));
          continue;
        }
        const changed =
          existing.info.target !== machine.target ||
          existing.info.session !== machine.session ||
          existing.info.enabled !== machine.enabled;
        existing.info.label = machine.label;
        existing.info.target = machine.target;
        existing.info.session = machine.session;
        existing.info.enabled = machine.enabled;
        if (changed) {
          this.stopServer(existing);
          existing.attempts = 0;
          existing.info.status = machine.enabled ? "connecting" : "disabled";
          existing.info.message = undefined;
        }
      }
      for (const [key, server] of this.servers) {
        if (!keep.has(key)) {
          this.stopServer(server);
          this.servers.delete(key);
        }
      }
      if (!this.servers.has(this.active)) this.active = LOCAL_ENDPOINT;
    } else if (listError) {
      const local = this.servers.get(LOCAL_ENDPOINT);
      if (local && local.info.status !== "online") local.info.message = listError;
    }
    for (const server of this.servers.values()) {
      if (server.info.enabled && !server.bridge && !server.restartTimer) this.startServer(server);
    }
    this.publish();
  }

  setActive(endpoint: EndpointKey): void {
    if (!this.servers.has(endpoint) || endpoint === this.active) return;
    this.active = endpoint;
    for (const server of this.servers.values()) {
      server.bridge?.send({ type: "surface_active", active: server.info.key === endpoint });
    }
  }

  setGeometry(geometry: Geometry): void {
    this.geometry = geometry;
    for (const server of this.servers.values()) {
      server.bridge?.send({ type: "resize", ...geometry });
    }
  }

  send(endpoint: EndpointKey, command: BridgeCommand): void {
    this.servers.get(endpoint)?.bridge?.send(command);
  }

  setFocused(focused: boolean): void {
    for (const server of this.servers.values()) server.bridge?.send({ type: "focus", focused });
  }

  request(endpoint: EndpointKey, method: string, params?: unknown): Promise<ApiResponse> {
    const server = this.servers.get(endpoint);
    if (!server?.bridge) {
      return Promise.resolve({ id: "", error: { code: "server_unavailable", message: "server is not connected" } });
    }
    const id = `gui-${this.nextRequestId++}`;
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        server.pending.delete(id);
        resolve({ id, error: { code: "timeout", message: `${method} timed out` } });
      }, REQUEST_TIMEOUT_MS);
      server.pending.set(id, { resolve, timer });
      server.bridge?.send({ type: "request", id, method, params: params ?? {} });
    });
  }

  reconnect(endpoint: EndpointKey): void {
    const server = this.servers.get(endpoint);
    if (!server || !server.info.enabled) return;
    this.stopServer(server);
    server.attempts = 0;
    this.startServer(server);
    this.publish();
  }

  dispose(): void {
    this.disposed = true;
    for (const server of this.servers.values()) this.stopServer(server);
  }

  private newServer(info: ServerInfo): Server {
    return { info, bridge: null, attempts: 0, restartTimer: null, pending: new Map() };
  }

  private startServer(server: Server): void {
    if (this.disposed) return;
    const bridge = new BridgeProcess(this.bin, server.info.key, this.geometry);
    server.bridge = bridge;
    server.info.status = "connecting";
    bridge.on("message", (message) => this.onMessage(server, bridge, message));
    bridge.on("exit", (code, stderr) => this.onExit(server, bridge, code, stderr));
  }

  private stopServer(server: Server): void {
    if (server.restartTimer) {
      clearTimeout(server.restartTimer);
      server.restartTimer = null;
    }
    const bridge = server.bridge;
    server.bridge = null;
    bridge?.removeAllListeners();
    bridge?.stop();
    this.failPending(server, "server disconnected");
  }

  private failPending(server: Server, message: string): void {
    for (const [id, pending] of server.pending) {
      clearTimeout(pending.timer);
      pending.resolve({ id, error: { code: "server_unavailable", message } });
    }
    server.pending.clear();
  }

  private onMessage(server: Server, bridge: BridgeProcess, message: BridgeMessage): void {
    if (server.bridge !== bridge) return;
    switch (message.type) {
      case "status":
        server.info.status = message.status;
        server.info.message = message.message;
        this.publish();
        break;
      case "hello":
        bridge.send({ type: "resize", ...this.geometry });
        if (server.info.key !== this.active) bridge.send({ type: "surface_active", active: false });
        break;
      case "snapshot":
        // A snapshot means the connection is fully established.
        server.attempts = 0;
        break;
      case "response": {
        const pending = server.pending.get(message.id);
        if (pending) {
          clearTimeout(pending.timer);
          server.pending.delete(message.id);
          pending.resolve(message.response);
        }
        return;
      }
      default:
        break;
    }
    this.hooks.bridgeMessage(server.info.key, message);
  }

  private onExit(server: Server, bridge: BridgeProcess, code: number | null, stderr: string): void {
    if (server.bridge !== bridge) return;
    server.bridge = null;
    this.failPending(server, "server disconnected");
    if (this.disposed) return;
    if (code === EXIT_USAGE) {
      server.info.status = "unavailable";
      server.info.message = stderr || "gui-bridge rejected its arguments; is goat-herdr up to date?";
      this.publish();
      return;
    }
    const attention = server.info.status === "attention";
    if (!attention) {
      server.info.status = "reconnecting";
      if (!server.info.message && stderr) server.info.message = stderr;
    }
    const delay = restartDelayMs(server.attempts, attention);
    server.attempts += 1;
    server.restartTimer = setTimeout(() => {
      server.restartTimer = null;
      if (server.info.enabled && !this.disposed) {
        this.startServer(server);
        this.publish();
      }
    }, delay);
    this.publish();
  }

  private publish(): void {
    this.hooks.serversChanged(this.list());
  }
}
