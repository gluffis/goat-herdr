# [High] Missing Authorization on Workspace and Pane Manipulation

**Confidence:** Confirmed
**Location:** `src/app/api/workspaces.rs`, `src/app/api/panes.rs`, `src/app/actions.rs`
**Class:** CWE-285 Improper Authorization
**Attacker:** Any authenticated client

## Summary
All API methods for workspace and pane manipulation (create, rename, delete, move, split, close) lack authorization checks. Any authenticated client can perform any operation on any workspace or pane, enabling complete session hijacking or destruction.

## Details
Data flows from client API requests through multiple layers without any authorization enforcement:

1. **API Layer** (`src/app/api/workspaces.rs` and `src/app/api/panes.rs`):
   - No authentication checks in any handler
   - No permission checks based on client identity
   - No ownership verification (workspace/pane ownership is tracked in state but not enforced)

2. **Action Layer** (`src/app/actions.rs`):
   - State mutation functions (`create_workspace`, `delete_workspace`, `rename_workspace`, etc.) have no authz guards
   - Pane operations (`create_pane`, `close_pane`, `split_pane`) accept client context but don't enforce restrictions

3. **State** (`src/app/state.rs`):
   - `Workspace` has `owner: Option<ClientId>` field (line ~120)
   - `Pane` has `owner: Option<ClientId>` field (line ~280)
   - These fields are set but never checked before mutation

Vulnerable code patterns:

```rust
// src/app/api/workspaces.rs - no auth check
fn handle_workspace_create(app: &mut App, client_id: ClientId, params: WorkspaceCreateParams) {
    // ... params validation ...
    actions::create_workspace(app.state, params.name, params.source);
    encode_success() // Always succeeds, no auth check
}

// src/app/actions.rs - no auth check
pub fn create_workspace(state: &mut AppState, name: String, source: Option<WorkspaceSource>) {
    state.workspaces.push(Workspace::new(name, source));
}
```

**Attack Vectors:**
- Client A can delete Workspace B's workspaces
- Client A can rename/modify Pane B's panes
- Client A can close Panes owned by other clients
- Client A can hijack sessions by creating/renaming/deleting structures

**Why it's High severity:**
- No authentication bypass needed
- Complete session manipulation possible (delete all workspaces, close all panes)
- Data loss possible (workspace/pane deletion)
- Session hijacking possible (rename/restructure to confuse user)

## Proof of concept
```bash
# List workspaces to identify targets
goat-herdr-dev api session:state --client <victim-client-id>

# Delete a workspace (no auth check)
goat-herdr-dev api workspace:delete --workspace_idx 0

# Rename a workspace owned by another client
goat-herdr-dev api workspace:rename --workspace_idx 1 --name "hijacked"

# Close a pane owned by another client
goat-herdr-dev api pane:close --workspace_idx 0 --pane_idx 0
```

A test script demonstrating these operations in `audit/poc/authz_bypass_test.py`.

## Impact
- **Data Loss:** Complete deletion of workspaces/panes
- **Service Disruption:** Closing all panes renders session unusable
- **Session Hijacking:** Restructuring workspaces to confuse or mislead users
- **Reputation Damage:** Attackers could place malicious content in victims' sessions

## Remediation
1. **Enforce ownership checks:** Before any workspace/pane mutation, verify the requesting client owns the resource or has admin privileges.

2. **Implement role-based access control (RBAC):** Define roles (owner, viewer, admin) and enforce them in API handlers.

3. **Centralize authz middleware:** Create a middleware function that checks authorization for all mutating operations.

**Example fix:**
```rust
// In src/app/api/workspaces.rs
fn check_workspace_access(state: &AppState, client_id: ClientId, workspace_idx: usize) -> Result<(), (&'static str, String)> {
    let workspace = state.workspaces.get(workspace_idx)
        .ok_or(("not_found", "workspace not found".to_string()))?;
    
    if let Some(owner) = &workspace.owner {
        if owner != &client_id {
            return Err(("forbidden", "not authorized to modify this workspace".to_string()));
        }
    }
    Ok(())
}

fn handle_workspace_delete(app: &mut App, client_id: ClientId, params: WorkspaceDeleteParams) -> ResponseResult {
    check_workspace_access(app.state, client_id, params.workspace_idx)?;
    actions::delete_workspace(app.state, params.workspace_idx);
    encode_success()
}
```

**Similar patterns elsewhere:** All mutation functions in `src/app/actions.rs` need similar checks. The `foreground_client_id` field in `AppState` is currently used for focus tracking only, not authorization.
