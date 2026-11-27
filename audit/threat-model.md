# Threat Model

**Last Updated:** 2026-11-26  
**Application:** goat-herdr (fork of herdr)  
**Architecture:** Local IPC server with TUI client

---

## Assets

| Asset | Description | Sensitivity |
|-------|-------------|-------------|
| `AppState` | In-memory session state (workspaces, panes, agents, terminal state) | Medium |
| `AppState` + `PaneState` | Terminal buffer contents, scrollback, output | Medium |
| Worktree directories | Local filesystem paths where panes execute | Medium |
| Plugin commands | Arbitrary command execution via plugin infrastructure | High |
| Socket endpoint | `herdr.sock` (local IPC via `interprocess`/`zbus`) | Low |
| Agent detection | Agent status tracking and command routing | Low |
| Configuration files | `~/.config/goat-herdr/` and bundled manifests | Low |

---

## Threat Actors

| Actor | Capabilities | Goals |
|-------|--------------|-------|
| **Anonymous local user** | Can connect to `herdr.sock` if permissions allow | Data exfiltration, privilege escalation, code execution |
| **Authenticated client** | Full access to all API methods via JSON RPC over socket | Same as anonymous; no authorization checks exist |
| **Malicious plugin** | Arbitrary command execution with controlled arguments | Command injection, data theft, lateral movement |
| **Local attacker with file access** | Can modify config, plugins, or worktree paths | Path traversal, command injection, persistence |

---

## Trust Boundaries

| Boundary | Source | Sink | Current Protection |
|----------|--------|------|---------------------|
| IPC socket connection | Client → Server | `src/ipc.rs::ipc_stream_handler` | None (any process in same user namespace) |
| API method dispatch | Request → Handler | `src/app/api/*.rs` | None (all methods available to all connected clients) |
| State mutation | API → `AppState` | `src/app/actions.rs` | None (pure functions, no authZ) |
| Plugin command execution | `plugins/runtime.rs` → `std::process::Command` | Shell/command invocation | None (user-controlled args passed directly) |
| Worktree path resolution | `worktrees.rs` → `Path` operations | Filesystem | Absolute paths only (no traversal protection) |
| Agent detection input | Screen buffer → `src/detect/*.toml` | Agent classification | Input validation only (not a security boundary) |
| Environment variable validation | `env.rs` → `validate_env_var` | Environment | Limited: length and allowed prefix checks |

---

## High-Risk Data Flows

### 1. Plugin Command Execution (HIGH RISK)

```
User → CLI/API → src/app/api/plugins/runtime.rs::run_command()
  → std::process::Command::new(&command).args(&args).current_dir(&workdir)
```

**Risk:** Any authenticated client (or any local process with socket access) can execute arbitrary commands with user privileges.

**Attack surface:**
- `plugin.run_command` method (JSON API)
- `plugin.run_command_raw` method (JSON API)
- Plugin manifests can define commands with user-provided args

**Mitigations absent:**
- No authentication check beyond socket connection
- No argument sanitization or allowlist
- No working directory restriction beyond absolute path check

### 2. Workspace/Pane Manipulation (MEDIUM RISK)

```
User → API → src/app/api/workspaces.rs::set_workspace_layout()
  → AppState mutation
```

**Risk:** Any client can manipulate workspace layout, tab ordering, pane splitting, and terminal state.

**Attack surface:**
- All workspace methods (`workspace.*` prefix in API)
- All pane methods (`pane.*` prefix in API)
- All session snapshot APIs (`session.*` prefix)

**Mitigations absent:**
- No RBAC or permission model
- No method-level authorization checks
- State mutations are pure functions with no authorization guard

### 3. Path Operations (MEDIUM RISK)

```
User → API → src/app/api/worktrees.rs::create_worktree()
  → Path operations (absolute check only)
```

**Risk:** Path traversal if absolute path check is bypassed or if worktree is created in sensitive location.

**Attack surface:**
- `worktree.create` method
- `worktree.clone` method

**Mitigations present:**
- Paths must be absolute (`Path::is_absolute()` check)

**Mitigations absent:**
- No traversal detection (`..` in path)
- No allowlist of permitted directories
- No sandboxing of worktree location

---

## Attack Vectors

| Vector | Severity | Description | Feasibility |
|--------|----------|-------------|-------------|
| Socket-based command injection | Critical | Connect to local socket, call `plugin.run_command` with malicious args | Medium (requires local access) |
| Plugin manifest manipulation | High | Modify plugin manifest to inject shell metacharacters in `command` or `args` | High (local file write) |
| Workspace tampering | Medium | Malicious client manipulates workspace state (tab order, pane layout) | Medium (any socket connection) |
| Path traversal via worktree | Medium | Create worktree in sensitive directory via crafted path | Low (absolute path check in place) |
| Agent detection bypass | Low | Modify bundled manifest to misclassify agents | Medium (requires config overwrite) |
| Session snapshot abuse | Medium | Extract full session state (including terminal buffers) | Medium (any socket connection) |

---

## Security Controls

| Control | Status | Notes |
|---------|--------|-------|
| **Authentication** | Socket-based only | Any process in same user namespace can connect |
| **Authorization** | None | All API methods available to all clients |
| **Input validation** | Partial | ID parsing, bounds checking, env var validation present |
| **Path traversal protection** | None | Absolute path check only |
| **Command injection protection** | None | User args passed directly to `std::process::Command` |
| **Role-based access control** | None | No roles or permissions model |
| **Audit logging** | None | No security event logging |

---

## Security Properties

| Property | Current State | Target State |
|----------|---------------|--------------|
| Least privilege | ❌ All clients have full access | ✅ RBAC or method-level permissions |
| Defense in depth | ❌ Single trust boundary | ✅ Socket + authentication + authorization |
| Secure defaults | ⚠️ No authZ checks | ✅ Deny-by-default with opt-in permissions |
| Input validation | ⚠️ Partial | ✅ Strict allowlists for commands and paths |
| Auditability | ❌ No logging | ✅ Security event logging |

---

## Recommendations Priority

1. **Add authentication layer** (e.g., socket credentials, token-based)
2. **Implement authorization checks** (method-level or RBAC)
3. **Sanitize plugin command arguments** (escape shell metacharacters)
4. **Add path traversal protection** (validate no `..` in paths)
5. **Add audit logging** for security-relevant operations

---

## References

- `src/ipc.rs`: IPC stream handler and protocol dispatch
- `src/app/api/plugins/runtime.rs`: Plugin command execution
- `src/app/api/worktrees.rs`: Worktree path operations
- `src/app/api/workspaces.rs`: Workspace manipulation
- `src/app/api/session.rs`: Session snapshot APIs
- `src/app/actions.rs`: Pure state mutations
- `src/protocol/wire.rs`: Wire protocol v22
