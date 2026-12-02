import { useState } from "react";

import type { EndpointKey, ShellSnapshot } from "../../shared/protocol";
import { call } from "../api";
import { InlineRename } from "./InlineRename";
import { StatusDot } from "./Sidebar";

export function TabBar({ endpoint, snapshot }: { endpoint: EndpointKey; snapshot: ShellSnapshot | null }) {
  const [renaming, setRenaming] = useState<string | null>(null);
  if (!snapshot) return <div className="tabbar" />;
  const workspaceId = snapshot.focused_workspace_id;
  const tabs = snapshot.tabs.filter((tab) => tab.workspace_id === workspaceId);
  const paneId = snapshot.focused_pane_id;
  return (
    <div className="tabbar" role="tablist">
      {tabs.map((tab) => (
        <div
          key={tab.tab_id}
          role="tab"
          aria-selected={tab.focused}
          className={`tab ${tab.focused ? "tab-focused" : ""}`}
          onClick={() => void call(endpoint, "tab.focus", { tab_id: tab.tab_id })}
          onAuxClick={(event) => {
            if (event.button === 1) void call(endpoint, "tab.close", { tab_id: tab.tab_id });
          }}
        >
          <StatusDot status={tab.agent_status} />
          {renaming === tab.tab_id ? (
            <InlineRename
              value={tab.label}
              label={`Rename tab ${tab.label}`}
              onCommit={(label) => void call(endpoint, "tab.rename", { tab_id: tab.tab_id, label })}
              onDone={() => setRenaming(null)}
            />
          ) : (
            <span title="Double-click to rename" onDoubleClick={() => setRenaming(tab.tab_id)}>
              {tab.label}
            </span>
          )}
          {tab.zoomed && <span className="badge">zoom</span>}
          <button
            className="tab-close"
            aria-label={`Close tab ${tab.label}`}
            onClick={(event) => {
              event.stopPropagation();
              void call(endpoint, "tab.close", { tab_id: tab.tab_id });
            }}
          >
            ×
          </button>
        </div>
      ))}
      {workspaceId && (
        <button
          className="tab-new"
          aria-label="New tab"
          title="New tab"
          onClick={() => void call(endpoint, "tab.create", { workspace_id: workspaceId, focus: true })}
        >
          +
        </button>
      )}
      <div className="tabbar-spacer" />
      {paneId && (
        <div className="pane-actions">
          <button
            title="Split right"
            onClick={() => void call(endpoint, "pane.split", { target_pane_id: paneId, direction: "right", focus: true })}
          >
            ◫ Split
          </button>
          <button
            title="Split down"
            onClick={() => void call(endpoint, "pane.split", { target_pane_id: paneId, direction: "down", focus: true })}
          >
            ⊟ Split
          </button>
          <button title="Zoom pane" onClick={() => void call(endpoint, "pane.zoom", { pane_id: paneId })}>
            ⤢
          </button>
          <button title="Close pane" onClick={() => void call(endpoint, "pane.close", { pane_id: paneId })}>
            ✕
          </button>
        </div>
      )}
    </div>
  );
}
