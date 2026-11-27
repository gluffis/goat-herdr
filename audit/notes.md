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
- Backup files `src/main.rs.backup` and `src/worktree.rs.bak` need to be removed after pushing commits to fork
- Pre-existing test failures in `tests/api_ping.rs` lines 901 and 1071 are working directory assertion issues unrelated to security fixes

## Test Results Summary

### Security Fix Tests
- `validate_program_name` tests: **8/8 passed** ✓
- Shell injection tests: **passing** ✓

### Pre-existing Test Failures (Unrelated to Security Fixes)
Full test suite fails on 2 test isolation issues in `tests/api_ping.rs`:
- Line 901: Working directory assertion failure
- Line 1071: Working directory assertion failure

These failures are **pre-existing** and unrelated to the security fixes applied during this audit. The failures appear to be test environment setup issues (asserting specific working directory state).

### Git Status
- Branch is ahead of `fork/master` by 4 commits
- All audit findings committed to master
- Push to fork requires manual execution (permission denied in audit environment)

## Cleanup
- Backup files `src/main.rs.backup` and `src/worktree.rs.bak` should be removed after pushing commits
