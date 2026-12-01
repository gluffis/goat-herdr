import { useSyncExternalStore } from "react";

import type { BridgeMessage, EndpointKey, ServerInfo, ShellSnapshot } from "../shared/protocol";
import { LOCAL_ENDPOINT } from "../shared/protocol";
import { SurfaceModel } from "./terminal/surface";

export interface EndpointState {
  snapshot: ShellSnapshot | null;
  methods: string[];
  /** Mutable; repaint by watching `surface.version`, not React renders. */
  surface: SurfaceModel | null;
  lastError: string | null;
}

export interface StoreState {
  servers: ServerInfo[];
  endpoints: ReadonlyMap<EndpointKey, EndpointState>;
  active: EndpointKey;
}

type Listener = () => void;

/**
 * Renderer state for every connected server. Snapshot and status changes publish a
 * new immutable `StoreState`; surface frames mutate the endpoint's `SurfaceModel`
 * so a busy terminal does not re-render React.
 */
export class Store {
  private state: StoreState = { servers: [], endpoints: new Map(), active: LOCAL_ENDPOINT };
  private readonly listeners = new Set<Listener>();

  subscribe = (listener: Listener): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getState = (): StoreState => this.state;

  setServers(servers: ServerInfo[]): void {
    const endpoints = new Map(this.state.endpoints);
    for (const key of endpoints.keys()) {
      if (!servers.some((server) => server.key === key)) endpoints.delete(key);
    }
    const active = servers.some((server) => server.key === this.state.active) ? this.state.active : LOCAL_ENDPOINT;
    this.publish({ ...this.state, servers, endpoints, active });
  }

  setActive(active: EndpointKey): void {
    if (active !== this.state.active) this.publish({ ...this.state, active });
  }

  endpoint(key: EndpointKey): EndpointState | undefined {
    return this.state.endpoints.get(key);
  }

  handleBridge(key: EndpointKey, message: BridgeMessage): void {
    const current = this.state.endpoints.get(key) ?? { snapshot: null, methods: [], surface: null, lastError: null };
    switch (message.type) {
      case "hello":
        this.update(key, { ...current, methods: message.methods, lastError: null });
        break;
      case "snapshot":
        this.update(key, { ...current, snapshot: message.snapshot });
        break;
      case "surface":
        if (current.surface) {
          current.surface.replace(message.surface);
        } else {
          this.update(key, { ...current, surface: new SurfaceModel(message.surface) });
        }
        break;
      case "patch":
        current.surface?.applyPatch(message.patch);
        break;
      case "error":
        this.update(key, { ...current, lastError: message.message });
        break;
      case "status":
        if (message.status !== "online" && message.status !== "connecting") {
          // A reconnect starts from a fresh surface.
          this.update(key, { ...current, surface: null });
        }
        break;
      default:
        break;
    }
  }

  clearError(key: EndpointKey): void {
    const current = this.state.endpoints.get(key);
    if (current?.lastError) this.update(key, { ...current, lastError: null });
  }

  private update(key: EndpointKey, endpoint: EndpointState): void {
    const endpoints = new Map(this.state.endpoints);
    endpoints.set(key, endpoint);
    this.publish({ ...this.state, endpoints });
  }

  private publish(state: StoreState): void {
    this.state = state;
    for (const listener of this.listeners) listener();
  }
}

export const store = new Store();

export function useStore(): StoreState {
  return useSyncExternalStore(store.subscribe, store.getState);
}
