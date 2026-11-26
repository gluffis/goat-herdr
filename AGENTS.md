# goat-herdr

Terminal based agent runtime for coding agents. goat-herdr is a fork of
[herdr](https://github.com/herdrdev/herdr).

## About this fork

- Maintainer: GitHub user `gluffis`. Repository: `git@github.com:gluffis/goat-herdr.git`
  (remote `fork`; local `master` tracks `fork/master`). Work on `master` or a
  topic branch and push to the fork. Upstream's contributor policy, maintainer
  list, CI workflows, and release process do not apply here.
- Naming: the binary, Cargo package, Debian package, and config/state folders
  are `goat-herdr` (`goat-herdr-dev` for debug builds), so it installs next to
  upstream herdr. Keep compatibility identifiers unchanged: `HERDR_*`
  environment variables, `TERM_PROGRAM=herdr`, `herdr.sock`,
  `herdr-plugin.toml`, `herdr:` integration source tags, integration asset file
  names, and protocol/wire strings. Use `crate::BIN_NAME` instead of writing the
  command name in code.
- No self-update and no remote binary downloads: upstream's release feed serves
  a different build. Users update by rebuilding or installing a newer `.deb`
  (`packaging/debian/build-deb.sh`).
- The README TODO list tracks features skipped relative to upstream. The plan
  for them lives locally in `.local/prd/todo-plan.md`.

## Universal Project Rules

### Principles

- **State is separated from runtime.** `AppState` is pure data, testable without PTYs or async. `PaneState` is separate from `PaneRuntime`. Workspace logic doesn't need real terminals.
- **Render is pure.** `compute_view()` handles geometry and mutations. `render()` takes `&AppState` and only draws. Never mutate state during render.
- **No god objects.** If a module is doing too many things, split it. `app/` is already split into state, actions, and input. Keep it that way.
- **Platform code is isolated.** OS-specific behavior lives in the matching `src/platform/<os>.rs` file, with only shared traits, types, wrappers, and testable contracts in `src/platform/mod.rs`. Core modules don't have `#[cfg(target_os)]`.
- **Detection is decoupled.** The detector reads a screen snapshot, never touches the parser or viewport state.
- **Screen detection is evidence-based.** When changing `src/detect/manifests/`, first capture the relevant bottom-buffer state with `goat-herdr agent read <pane> --source detection --format text` and, when styling or alternate screen behavior matters, `--format ansi`. Decide which visible controls are invariant, which are alternatives, and encode them as explicit AND/OR gates. Do not match whole-pane incidental text, and do not use the user-visible viewport for agent status because users can scroll it.
- **UI patterns should be reused.** goat-herdr is a mouse-first TUI. New dialogs, onboarding, settings, and post-update flows should follow the existing UI/UX language and interaction patterns instead of inventing one-off screens. Prefer reusing existing modal/screen structure, affordances, and close actions so the app feels consistent.

### Multiplicative performance paths

Treat work reachable from view computation, rendering, background-pane resizing,
PTY parsing, detection, and client frame fanout as multiplicative. Before adding
work, identify its frequency and cardinality: per byte, event, or render × panes,
tabs, or workspaces × attached clients.

Inside pane-scaled render and layout loops:

- Use narrow terminal-state accessors. Do not collect aggregate input state,
  format terminal snapshots, inspect process trees, perform filesystem I/O, or
  allocate when one scalar fact is enough.
- Keep terminal-core lock duration minimal.
- Preserve hidden-source and retained-render early exits. Hidden panes still
  parse output, but their output must not trigger presentation work merely to
  keep terminal or detection state current.
- When a change adds or widens work in one of these loops, profile fixed geometry
  with 1 and at least 15 populated panes and report the scaling delta. Use
  `just bench-render-scale` to exercise both background-workspace and active-pane
  cardinality when applicable.

Prefer deterministic operation or architecture tests to wall-clock CI limits.
Performance benchmarks are supporting evidence, not substitutes for behavioral
coverage. Before a stable release, `just bench-release-smoke` must compare the
candidate with the current stable binary under hidden and visible output. When
the result moves materially or when validating performance work, repeat it with
`HERDR_PERF_SAMPLE_SECONDS=60` and investigate the affected scenario.

### Runtime/client boundary guardrail

goat-herdr is migrating toward a server-owned runtime protocol with the TUI as one client. New work should not deepen the current server/TUI coupling.

Before adding state, API fields, events, commands, or socket messages, classify the feature:

- Shared runtime/session fact: belongs in server state and should be exposed through the JSON API/event path when practical.
- TUI presentation state: belongs only in the TUI/client layer.

Do not add new shared behavior that only works through the private TUI client socket. Use neutral server/API names, not UI-surface names like sidebar, row, card, or widget.

Examples:

- Pane/agent metadata, process state, terminal state, events: server/runtime.
- Sidebar layout, token placement, colors, selection, modals, mouse/viewport state: TUI/client.
- Workspace/tab/pane remain shared session organization for now, but avoid making them mandatory identity for unrelated runtime features.

### Stable client endpoint contract

The client-owned TUI endpoint generation is independent from the private same-install protocol. Generation 1 is the compatibility floor for Local, SSH, and Cloud connections and must remain available unless retired for a security reason.

- Named core codecs are immutable. Do not add, remove, reorder, or reinterpret fields or enum variants reachable from a published codec. Introduce a new codec name and keep the old codec as a fallback instead.
- Keep baseline JSON handshake and snapshot fields required. New JSON fields must be optional or have field-specific defaults; new enum values need an `Unknown` fallback where older clients can safely ignore them.
- Add server features through advertised API methods and optional snapshot data when possible. A missing optional feature must disable only that action, not reject the connection.
- Do not change the meaning or load-bearing parameter shape of an advertised endpoint method. If an old server could ignore a new field and incorrectly report success, add a new method name or a separately advertised capability and omit that field without it.
- Missing methods, rejections, timeouts, and unavailable servers are client-local outcomes. They must not disconnect other compatible servers, and typing in a pane must not dismiss their notices.
- Frozen endpoint fixtures, bincode digests, wire-tag tests, and `tests/fixtures/endpoint-method-shapes-v1.json` are compatibility contracts. Never update a generation-1 expectation merely to bless a wire change; create and negotiate a new codec or method.
- Stable and preview update manifests advertise `endpoint_generation`. Keep release tooling aligned so an older updater knows when a new server generation really requires replacement.
- Existing-value digests cannot detect an appended enum variant. Review every enum reachable from a frozen codec as append-closed even when tests remain green.

## Testing

Use `just` recipes by default instead of invoking cargo or scripts directly.

```bash
just test               # cargo nextest + maintenance script tests
just check              # formatting check + cargo nextest + maintenance script tests
```

Run `just check` before committing unless the maintainer explicitly accepts narrower validation. Do not bypass failing checks; fix the failure or explain exactly why a narrower check is enough.

Windows is not built or tested in this fork. `just windows-lint` runs clippy for the Windows target from Linux or macOS (no SDK needed) to catch `cfg(windows)` breakage; `just check` includes it.

Unit tests live next to the code (`#[cfg(test)] mod tests`). New `AppState` or `Workspace` behavior should be testable with `AppState::test_new()` and `Workspace::test_new()` without PTYs.

For broad refactors or release-risk regressions, classify the risk before editing. Treat changes as refactor-risk when they touch two or more core surfaces, persisted state, protocol/API IDs, workspace/tab/pane identity, restore/handoff, agent detection authority, or UI/input state projection. Before moving code, identify the protected behavior and add or name characterization tests. Identity/state refactors should use the test-only invariants `AppState::assert_invariants_for_test()` or `Workspace::assert_invariants_for_test()` with adversarial state from `AppState::test_with_adversarial_identity_state()` or `Workspace::test_adversarial_identity_state()`. Run a roundtable for broad refactors and release-risk regressions, not for routine local fixes.

When testing a new build from inside an existing goat-herdr session, use
`cargo run -- ...` and clear inherited socket overrides so the debug binary
talks to the debug `goat-herdr-dev` server instead of the installed server:

```bash
env -u HERDR_SOCKET_PATH -u HERDR_CLIENT_SOCKET_PATH cargo run -- <command>
```

## Agent Detection Updates

Agent detection changes should use the manifest hot-reload loop. Use the project-local `goat-herdr-throwaway-repro` skill to create a disposable named session and drive the real agent UI through Herdr's CLI/API into the target state. Read the pane with `goat-herdr agent read <pane> --source detection --format text` and inspect matching with `goat-herdr agent explain <pane> --json`. Update the bundled manifest in `src/detect/manifests/<agent>.toml`, copy that manifest to the local override path at `~/.config/goat-herdr/agent-detection/<agent>.toml`, then run `goat-herdr server reload-agent-manifests` against the session under test. Before writing the override, check whether one already exists; never overwrite or remove a pre-existing override without alignment. Once the rule is correct, remove the temporary override or restore the previous one exactly so the committed bundled manifest remains the source of truth.

Unit-test Herdr's detection engine, not individual CLI agents' screen or title conventions. Use synthetic manifests and minimal input strings to test parsing, regions, matching, AND/OR/NOT gates, rule priority, skip-state semantics, source precedence, cache reload behavior, and update flow. Keep bundled-manifest schema validation, process identification, and integration hook/protocol tests. Do not add tests that classify captured or invented CLI screens against bundled agent rules, or freeze an agent's specific detection rule IDs and priorities.

Validate agent-specific detection behavior with live smoke tests through the manifest hot-reload loop above. Exercise the changed state and nearby transitions (idle, working, blocked, and background work where supported), including relevant optional OSC settings. Record the CLI version, observed signals, and outcomes. Passing engine tests proves the rules execute as written; it does not prove compatibility with the current CLI.

`distribution/agent-detection/` is upstream's remotely published catalog. goat-herdr does not publish it; keep it aligned with the bundled manifests when you change them so `just release-docs-check` stays green.

## Terminal engine

`crates/goat-vt` is the pure-Rust terminal engine (parser, grid, scrollback,
reflow, key/mouse encoders, text export). The app imports it as `crate::vt`;
`VtPaneTerminal` and `VtPaneCore` in `src/pane/terminal.rs` wrap it per pane.
Behavior the app depends on follows Ghostty and is pinned by the crate tests and
the app's terminal tests; when changing parsing, reflow, or reply formats, run
both.

Kitty graphics live in `crates/goat-vt/src/kitty/` (command parsing, image
loading, per-screen storage and placement render info) and
`crates/goat-vt/src/term/kitty_exec.rs` (APC capture and command execution).
Placement anchors are absolute row indices: keep them current when rows are
dropped from the front of a screen, and pass them through reflow with the cursor
pins. Animation frames live in `crates/goat-vt/src/kitty/animation.rs`, composed
eagerly into full RGBA frames; playback is client-driven (`a=a,c=N`) as in
upstream herdr, and nothing advances frames on a timer.

Cell widths and grapheme breaks come from `crates/goat-vt/src/unicode_tables.rs`,
generated by `scripts/gen_unicode_tables.py` from the UCD with Ghostty's
derivation rules; regenerate it instead of editing it, and check it with the
script's `--compare` option against a Ghostty-generated `props.zig`.

Idle compaction packs cold scrollback rows (`crates/goat-vt/src/term/packed.rs`).
Read history through `Term::line`, which decodes packed rows; `Term::raw_line`
only gives a row's version and flags. Work that rewrites every row (reflow,
style and link GC) unpacks history first. Packing never changes a row's
accounted size, so the scrollback budget holds the same lines.

## Docs

The README is the fork's front page; `docs/next/README.md` must stay identical
to it because upstream release tooling copies it over `README.md`.

Fork documentation lives in `docs/next/website/src/content/docs/` (English and
Japanese). Keep both languages in step: `python3
scripts/docs_translation_parity.py --docs-root docs/next/website/src/content/docs`
must pass. `docs/versions/` and `docs/preview/` are upstream snapshots; leave
them unchanged.

`skills/herdr/SKILL.md` is the agent skill printed by `goat-herdr --skill`;
update it when CLI behavior that agents use changes.

Put local PRDs, planning notes, and exploratory specs under `.local/prd/`;
`.local/` is ignored and locally controlled.

## Commit Style

Use lowercase conventional commits, no emojis, and no AI co-author lines. Keep
subjects descriptive.

Before committing, propose the commit message and get alignment.

When a commit relates to a GitHub issue on the fork, add a body line
`refs #<issue-number>` after the subject. Do not use closing keywords like
`fixes #<issue-number>`.

## Code Conventions

- Rust: no `unwrap()` in production code. Use `tracing` for logging. Use `#[allow]` only with a comment explaining why.
- Rust platform-specific code must be compile-gated. Put OS APIs and substantial OS behavior in `src/platform/`; when platform checks are needed elsewhere, use `#[cfg(windows)]`, `#[cfg(unix)]`, or target-specific `#[cfg(...)]` on imports, fields, functions, impls, and match arms so Windows-only code does not compile into Unix builds and Unix-only code does not compile into Windows builds. Use `cfg!(...)` only for pure cross-platform policy constants whose branches both compile on every target.
- Don't add dependencies without a reason. Check whether existing dependencies cover the need first.
- Integration asset versions (`HERDR_INTEGRATION_VERSION` markers and matching `*_INTEGRATION_VERSION` constants) are migration versions, not per-commit counters. Bump an asset once when it changes relative to the last released or deployed version.
- When changing the server/client wire protocol, compare `src/protocol/wire.rs::PROTOCOL_VERSION` against the protocol of goat-herdr builds already deployed. Bump it when that protocol changes incompatibly, once per deployed change. Update hardcoded protocol expectations and manual protocol fixtures in tests.
