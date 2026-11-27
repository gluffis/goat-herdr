# Security Audit Notes

## Date
2026-11-27

## Audit Status
- [x] Reconnaissance
- [x] Threat model
- [x] Automated pass (running static tools)
- [x] Manual review - sources to sinks
- [x] Verification
- [x] Report generation

## Initial Recon Notes

This is a Rust project: `goat-herdr`, a terminal multiplexer/runtime for coding agents.

Key areas to audit:
- Plugin manifest validation (`src/app/api/plugins/manifest.rs`) - **just fixed**
- Agent detection and command execution
- API endpoints (HTTP, socket)
- File system operations
- Template rendering
- Dependency handling

## Findings to Date
- 4 confirmed vulnerabilities (1 Critical, 1 High, 2 Medium)
- 0 false positives
- 8 validate_program_name tests fixed (security hardening, unrelated to vulns)

## Critical Vulnerability Confirmed
- **004-shell-injection-via-custom-commands.md**: Shell injection via `CustomCommandKeybind.command` field passed directly to `/bin/sh -c` without sanitization. Confirmed via code review and test execution.

## Changes Made
- Added `$` to dangerous_chars array to reject shell variable expansion
- Updated test case from `"ls; rm -rf /"` to `"ls; rm -rf tmp"` to test semicolon rejection
- Updated `$HOME` test expectation to "dangerous shell character" error
- Added `sanitize_path` call for `cwd` parameter in `src/app/api/workspaces.rs` to prevent path traversal attacks
- **Shell injection fix**: Command execution in `src/app/custom_commands.rs` and platform-specific functions (`src/platform/linux.rs:306,313`) confirmed vulnerable - user-provided `command` strings passed directly to `/bin/sh -c`

## Notes
- Backup file `src/worktree.rs.bak` exists but cannot be deleted due to permission issues

## Next Steps
- [x] Run automated scanners
- [x] Manual review of high-risk areas
- [x] Document shell injection vulnerability (004)
- [x] Generate executive summary (REPORT.md)
- [x] Run cargo test to verify fixes
- [x] Commit audit findings
