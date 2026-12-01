import { useState } from "react";

import type { AgentStatus, EndpointKey, ServerInfo, ShellAgent, ShellSnapshot } from "../../shared/protocol";
import { call, herdr } from "../api";
import { store, type StoreState } from "../store";

const STATUS_LABEL: Record<ServerInfo["status"], string> = {
  connecting: "connecting",
  online: "online",
  unavailable: "unavailable",
  attention: "needs attention",
  disconnected: "disconnected",
  reconnecting: "reconnecting",
  disabled: "disabled",
};

export function StatusDot({ status }: { status: AgentStatus | ServerInfo["status"] }) {
  return <span className={`dot dot-${status}`} aria-hidden />;
}

function agentLabel(agent: ShellAgent): string {
  return agent.name || agent.display_agent || agent.agent || agent.title || agent.pane_id;
}

function agentsByWorkspace(snapshot: ShellSnapshot): Map<string, ShellAgent[]> {
  const order = new Map(snapshot.agent_order.map((paneId, index) => [paneId, index]));
  const grouped = new Map<string, ShellAgent[]>();
  for (const agent of snapshot.agents) {
    const list = grouped.get(agent.workspace_id) ?? [];
    list.push(agent);
    grouped.set(agent.workspace_id, list);
  }
  for (const list of grouped.values()) {
    list.sort((a, b) => (order.get(a.pane_id) ?? 1e9) - (order.get(b.pane_id) ?? 1e9));
  }
  return grouped;
}

function activate(endpoint: EndpointKey): void {
  store.setActive(endpoint);
  herdr().setActive(endpoint);
}

function ServerMenu({ server, onClose }: { server: ServerInfo; onClose: () => void }) {
  const run = (action: () => Promise<void>) => {
    onClose();
    action().catch((error: unknown) =>
      store.handleBridge(server.key, { type: "error", message: error instanceof Error ? error.message : String(error) }),
    );
  };
  return (
    <div className="menu" role="menu" onMouseLeave={onClose}>
      {server.enabled && (
        <button role="menuitem" onClick={() => run(() => herdr().reconnectServer(server.key))}>
          Reconnect
        </button>
      )}
      {server.kind === "ssh" && (
        <>
          <button
            role="menuitem"
            onClick={() => {
              const label = window.prompt("Server label", server.label);
              if (label && label.trim()) run(() => herdr().renameServer(server.key, label));
              else onClose();
            }}
          >
            Rename…
          </button>
          <button role="menuitem" onClick={() => run(() => herdr().setServerEnabled(server.key, !server.enabled))}>
            {server.enabled ? "Disable" : "Enable"}
          </button>
          <button
            role="menuitem"
            className="danger"
            onClick={() => {
              if (window.confirm(`Remove ${server.label}? Its remote sessions keep running.`)) {
                run(() => herdr().removeServer(server.key));
              } else {
                onClose();
              }
            }}
          >
            Remove
          </button>
        </>
      )}
    </div>
  );
}

function ServerSection({ server, state }: { server: ServerInfo; state: StoreState }) {
  const [menuOpen, setMenuOpen] = useState(false);
  const endpoint = state.endpoints.get(server.key);
  const snapshot = server.status === "online" ? endpoint?.snapshot ?? null : null;
  const active = state.active === server.key;
  const agents = snapshot ? agentsByWorkspace(snapshot) : new Map<string, ShellAgent[]>();

  return (
    <section className={`server ${active ? "server-active" : ""}`}>
      <header className="server-header">
        <button className="server-title" onClick={() => activate(server.key)} title={server.target ?? "This computer"}>
          <StatusDot status={server.status} />
          <span className="server-label">{server.label}</span>
          {server.kind === "ssh" && <span className="server-kind">ssh</span>}
        </button>
        <button className="icon" aria-label={`${server.label} options`} onClick={() => setMenuOpen((open) => !open)}>
          ⋯
        </button>
        {menuOpen && <ServerMenu server={server} onClose={() => setMenuOpen(false)} />}
      </header>
      {server.status !== "online" && (
        <p className={`server-status status-${server.status}`}>
          {STATUS_LABEL[server.status]}
          {server.message ? `: ${server.message}` : ""}
        </p>
      )}
      {snapshot && (
        <ul className="workspaces">
          {snapshot.workspaces.map((workspace) => {
            const focused = active && workspace.workspace_id === snapshot.focused_workspace_id;
            return (
              <li key={workspace.workspace_id}>
                <button
                  className={`workspace ${focused ? "workspace-focused" : ""}`}
                  onClick={() => {
                    activate(server.key);
                    void call(server.key, "workspace.focus", { workspace_id: workspace.workspace_id });
                  }}
                >
                  <StatusDot status={workspace.agent_status} />
                  <span className="workspace-number">{workspace.number}</span>
                  <span className="workspace-label">{workspace.label}</span>
                  {workspace.branch && <span className="branch">{workspace.branch}</span>}
                </button>
                {(agents.get(workspace.workspace_id) ?? []).map((agent) => (
                  <button
                    key={agent.pane_id}
                    className="agent"
                    onClick={() => {
                      activate(server.key);
                      void call(server.key, "pane.focus", { pane_id: agent.pane_id });
                    }}
                  >
                    <StatusDot status={agent.agent_status} />
                    <span className="agent-name">{agentLabel(agent)}</span>
                    <span className={`agent-status status-${agent.agent_status}`}>{agent.agent_status}</span>
                  </button>
                ))}
              </li>
            );
          })}
        </ul>
      )}
      {snapshot && (
        <button
          className="add-workspace"
          onClick={() => {
            activate(server.key);
            void call(server.key, "workspace.create", { focus: true });
          }}
        >
          + New workspace
        </button>
      )}
    </section>
  );
}

export function Sidebar({ state, onAddServer }: { state: StoreState; onAddServer: () => void }) {
  return (
    <nav className="sidebar" aria-label="Servers">
      <div className="sidebar-header">
        <span>Servers</span>
        <button className="icon" aria-label="Add server" title="Add server" onClick={onAddServer}>
          +
        </button>
      </div>
      <div className="sidebar-scroll">
        {state.servers.map((server) => (
          <ServerSection key={server.key} server={server} state={state} />
        ))}
      </div>
    </nav>
  );
}
