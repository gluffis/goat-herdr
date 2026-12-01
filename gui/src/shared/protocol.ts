// Types for the `goat-herdr gui-bridge` JSON-lines protocol (goat-herdr-gui-bridge-v1)
// and for the IPC between the Electron main process and the renderer.
//
// The wire-derived shapes mirror serde's JSON form of the Rust types in
// src/protocol/wire.rs (endpoint generation 1, which is frozen).

export const BRIDGE_PROTOCOL = "goat-herdr-gui-bridge-v1";

/** `local` or `ssh:<profile-id>`; matches `ClientEndpointId::storage_key`. */
export type EndpointKey = string;
export const LOCAL_ENDPOINT: EndpointKey = "local";

export type AgentStatus = "idle" | "working" | "blocked" | "done" | "unknown";

export interface ShellWorkspace {
  workspace_id: string;
  active_tab_id: string;
  number: number;
  label: string;
  custom_label: boolean;
  branch: string | null;
  git_ahead_behind: [number, number] | null;
  tokens: [string, string][];
  worktree: { key: string; label: string; is_linked_worktree: boolean } | null;
  focused: boolean;
  agent_status: AgentStatus;
}

export interface ShellTab {
  tab_id: string;
  workspace_id: string;
  number: number;
  label: string;
  custom_label: boolean;
  zoomed: boolean;
  focused: boolean;
  agent_status: AgentStatus;
}

export interface ShellPane {
  pane_id: string;
  workspace_id: string;
  tab_id: string;
  label: string | null;
  cwd: string | null;
  foreground_cwd: string | null;
  focused: boolean;
}

export interface ShellAgent {
  pane_id: string;
  workspace_id: string;
  tab_id: string;
  name: string | null;
  display_agent: string | null;
  agent: string | null;
  title: string | null;
  agent_status: AgentStatus;
  focused: boolean;
}

export interface ShellSnapshot {
  boot_id: string;
  revision: number;
  focused_workspace_id: string | null;
  focused_tab_id: string | null;
  focused_pane_id: string | null;
  agent_order: string[];
  workspaces: ShellWorkspace[];
  tabs: ShellTab[];
  panes: ShellPane[];
  agents: ShellAgent[];
  update_available: string | null;
  config_diagnostic: string | null;
}

/** `[symbol, fg, bg, modifier, hyperlink?]`, or `null` for a wide-character continuation. */
export type WireCell = [string, number, number, number] | [string, number, number, number, number] | null;

export interface CursorState {
  x: number;
  y: number;
  visible: boolean;
  shape: number;
}

export interface SurfaceRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface SurfacePane {
  pane_id: string;
  content_revision: number;
  rect: SurfaceRect;
  inner_rect: SurfaceRect;
  scrollbar_rect: SurfaceRect | null;
  scroll: { offset_from_bottom: number; max_offset_from_bottom: number; viewport_rows: number } | null;
  focused: boolean;
  mouse_reporting: boolean;
  alternate_screen_active: boolean;
}

export interface WireFrame {
  cells: WireCell[];
  width: number;
  height: number;
  cursor: CursorState | null;
  hyperlinks: string[];
}

export interface PopupSurface {
  terminal_id: string;
  title: string;
  frame: WireFrame;
  mouse_reporting: boolean;
}

export interface PaneSurface {
  boot_id: string;
  projection_revision: number;
  surface_revision: number;
  frame: WireFrame;
  panes: SurfacePane[];
  popup: PopupSurface | null;
}

export interface PatchRow {
  x: number;
  y: number;
  cells: WireCell[];
}

export interface SurfacePatch {
  boot_id: string;
  projection_revision: number;
  base_surface_revision: number;
  surface_revision: number;
  rows: PatchRow[];
  panes: SurfacePane[];
  cursor: CursorState | null;
}

export interface SemanticNotification {
  kind: "NeedsAttention" | "Finished" | "UpdateInstalled" | "Custom";
  title: string;
  body: string | null;
  agent?: string | null;
  workspace_id?: string | null;
  tab_id?: string | null;
  pane_id?: string | null;
}

export type BridgeStatus = "connecting" | "online" | "unavailable" | "attention" | "disconnected";

export interface ApiResponse {
  id: string;
  result?: unknown;
  error?: { code: string; message: string };
}

/** One line from the bridge's stdout. */
export type BridgeMessage =
  | { type: "status"; status: BridgeStatus; endpoint?: string; message?: string }
  | { type: "hello"; protocol: string; endpoint: string; methods: string[]; surface_active_supported: boolean }
  | { type: "snapshot"; snapshot: ShellSnapshot }
  | { type: "surface"; surface: PaneSurface }
  | { type: "patch"; patch: SurfacePatch }
  | { type: "notification"; notification: SemanticNotification }
  | { type: "response"; id: string; response: ApiResponse }
  | { type: "clipboard"; data: string }
  | { type: "title"; title: string | null }
  | { type: "bell"; count: number }
  | { type: "error"; message: string };

// ---------------------------------------------------------------------------
// Semantic input events (serde JSON form of `ClientPaneInputEvent`)
// ---------------------------------------------------------------------------

export type KeyCode =
  | "Backspace" | "Enter" | "Left" | "Right" | "Up" | "Down" | "Home" | "End"
  | "PageUp" | "PageDown" | "Tab" | "BackTab" | "Delete" | "Insert" | "Esc" | "Null"
  | { Char: string }
  | { F: number };

export type MouseButton = "Left" | "Right" | "Middle";

export type MouseKind =
  | { Down: MouseButton }
  | { Up: MouseButton }
  | { Drag: MouseButton }
  | "Moved" | "ScrollUp" | "ScrollDown" | "ScrollLeft" | "ScrollRight";

export type PaneInputEvent =
  | {
      Key: {
        code: KeyCode;
        modifiers: number;
        kind: "Press" | "Repeat" | "Release";
        repeat_count: number;
        generated_text?: string | null;
        tracks_release: boolean;
      };
    }
  | { TextCommit: string }
  | { Mouse: { kind: MouseKind; position: { Cell: { column: number; row: number } }; modifiers: number; lines: number } }
  | { Paste: string };

/** crossterm `KeyModifiers` bits. */
export const MOD_SHIFT = 0b0001;
export const MOD_CONTROL = 0b0010;
export const MOD_ALT = 0b0100;
export const MOD_SUPER = 0b1000;

export interface Geometry {
  cols: number;
  rows: number;
  cell_width_px: number;
  cell_height_px: number;
}

/** One line written to the bridge's stdin. */
export type BridgeCommand =
  | ({ type: "resize" } & Geometry)
  | { type: "input"; pane_id: string; events: PaneInputEvent[] }
  | { type: "popup_input"; terminal_id: string; events: PaneInputEvent[] }
  | { type: "focus"; focused: boolean }
  | { type: "surface_active"; active: boolean }
  | { type: "request"; id: string; method: string; params?: unknown }
  | { type: "shutdown" };

// ---------------------------------------------------------------------------
// Main <-> renderer IPC
// ---------------------------------------------------------------------------

export type ServerStatus = BridgeStatus | "disabled" | "reconnecting";

export interface ServerInfo {
  key: EndpointKey;
  kind: "local" | "ssh";
  label: string;
  target?: string;
  session?: string;
  enabled: boolean;
  status: ServerStatus;
  message?: string;
}

export interface AddServerRequest {
  target: string;
  label?: string;
  session?: string;
}

export interface NotificationTarget {
  endpoint: EndpointKey;
  workspace_id?: string | null;
  tab_id?: string | null;
  pane_id?: string | null;
}

/** API exposed on `window.herdr` by the preload script. */
export interface HerdrApi {
  listServers(): Promise<ServerInfo[]>;
  addServer(request: AddServerRequest): Promise<void>;
  renameServer(key: EndpointKey, label: string): Promise<void>;
  removeServer(key: EndpointKey): Promise<void>;
  setServerEnabled(key: EndpointKey, enabled: boolean): Promise<void>;
  reconnectServer(key: EndpointKey): Promise<void>;
  request(endpoint: EndpointKey, method: string, params?: unknown): Promise<ApiResponse>;
  sendInput(endpoint: EndpointKey, command: BridgeCommand): void;
  setActive(endpoint: EndpointKey): void;
  setGeometry(geometry: Geometry): void;
  readClipboard(): Promise<string>;
  writeClipboard(text: string): void;
  onServers(listener: (servers: ServerInfo[]) => void): () => void;
  onBridge(listener: (endpoint: EndpointKey, message: BridgeMessage) => void): () => void;
  onNotificationClick(listener: (target: NotificationTarget) => void): () => void;
}

export const IPC = {
  listServers: "servers:list",
  addServer: "servers:add",
  renameServer: "servers:rename",
  removeServer: "servers:remove",
  setServerEnabled: "servers:set-enabled",
  reconnectServer: "servers:reconnect",
  request: "bridge:request",
  sendInput: "bridge:send",
  setActive: "view:active",
  setGeometry: "view:geometry",
  readClipboard: "clipboard:read",
  writeClipboard: "clipboard:write",
  servers: "servers:changed",
  bridge: "bridge:event",
  notificationClick: "notification:click",
} as const;
