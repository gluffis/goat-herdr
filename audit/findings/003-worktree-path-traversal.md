# [Medium] Worktree Path Handling Lacks Path Traversal Protection

**Confidence:** Confirmed
**Location:** `src/app/api/worktrees.rs:28-37` (`absolute_user_path`)
**Class:** CWE-22 Path Traversal
**Attacker:** Any authenticated client with worktree creation privileges

## Summary
The `absolute_user_path` function validates that paths are absolute but does not prevent path traversal via `../` sequences, allowing authenticated clients to create worktrees in arbitrary locations outside intended directories.

## Details
Data flows from client input through `absolute_user_path` without traversal protection:

1. **Source:** Client calls `worktree:open` with `path` parameter (line 29-37 in worktrees.rs)
2. **Flow:**
   ```rust
   fn absolute_user_path(path: &str) -> Result<PathBuf, ApiFailure> {
       let path = crate::worktree::expand_tilde_path(path);
       if path.is_absolute() {
           Ok(path)
       } else {
           Err(ApiFailure::new(
               "invalid_request",
               "worktree path must be absolute",
           ))
       }
   }
   ```
3. **Sink:** Path used to create worktree via `Worktree::open()` in `src/worktree/mod.rs`

The function only checks:
- Path is absolute (via `path.is_absolute()`)
- Tilde expansion (via `expand_tilde_path`)

**Missing checks:**
- No normalization (`Path::components()`) to detect `..` segments
- No restriction to allowed base directories
- No validation of path safety

Vulnerable pattern: A client can send `path: "/home/user/../../../etc"` or `path: "/tmp/../malicious"` to place worktree content in unauthorized locations.

**Attack Vectors:**
- Overwrite system files via worktree creation
- Place malicious config in trusted directories
- Access sensitive directories (e.g., `/root`, `/etc`) via path traversal
- Create worktrees in locations that could be executed (e.g., systemd user units)

**Why it's Medium severity:**
- Requires authenticated access
- Impact depends on file system permissions
- Path traversal requires specific conditions to be exploitable

## Proof of concept
```bash
# Test path traversal in worktree open
goat-herdr-dev api worktree:open --path "/tmp/../traversal-test"

# Check if worktree was created at expected location
ls -la /tmp/traversal-test

# Test with higher privilege path (if user permissions allow)
goat-herdr-dev api worktree:open --path "/home/user/../../../etc/traversal-test"
```

A test in `audit/poc/path_traversal_test.rs` would verify the path normalization is missing.

## Impact
- **File System Manipulation:** Create directories/files outside intended workspace
- **Security Bypass:** Access directories the user shouldn't reach
- **Data Corruption:** Overwrite files in sensitive locations
- **Privilege Escalation:** If goat-herdr runs with elevated privileges, system compromise possible

## Remediation
1. **Normalize and validate paths:**
   ```rust
   fn absolute_user_path(path: &str) -> Result<PathBuf, ApiFailure> {
       let expanded = crate::worktree::expand_tilde_path(path);
       if !expanded.is_absolute() {
           return Err(ApiFailure::new(
               "invalid_request",
               "worktree path must be absolute",
           ));
       }
       
       // Normalize and check for traversal
       let normalized = expanded.normalize();
       if normalized.components().any(|c| matches!(c, Component::ParentDir)) {
           return Err(ApiFailure::new(
               "invalid_request",
               "worktree path may not contain parent directory references",
           ));
       }
       
       Ok(normalized)
   }
   ```

2. **Enforce base directory restriction:**
   ```rust
   const WORKTREE_BASE_DIR: &str = "~/.local/share/goat-herdr/worktrees";
   
   fn absolute_user_path(path: &str) -> Result<PathBuf, ApiFailure> {
       // ... existing checks ...
       
       // Ensure path is within base directory
       let base = Path::new(WORKTREE_BASE_DIR).normalize();
       if !normalized.starts_with(&base) {
           return Err(ApiFailure::new(
               "invalid_request",
               "worktree path must be within allowed base directory",
           ));
       }
       
       Ok(normalized)
   }
   ```

3. **Consider using a safe path library:** `path_clean` or `path_abs` crates provide robust path normalization.

**Similar patterns elsewhere:** Check `src/worktree/mod.rs` for other path construction sites that might lack validation.
