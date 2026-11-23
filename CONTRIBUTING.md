# Contributing to goat-herdr

goat-herdr is a personal fork of [herdr](https://github.com/herdrdev/herdr), maintained by [gluffis](https://github.com/gluffis). Upstream's contributor policy, approved-contributor list, and CI do not apply here.

## Where to report a problem

- **Problems specific to this fork** (the Rust terminal engine, the `goat-herdr` name and folders, the Debian package, anything in the README TODO list): open an issue on [gluffis/goat-herdr](https://github.com/gluffis/goat-herdr/issues).
- **Problems that also happen in upstream herdr:** report them to [herdrdev/herdr](https://github.com/herdrdev/herdr) under its own rules. Please do not send upstream reports about goat-herdr builds.

A good bug report says what you did, what you expected, what happened instead, and the shortest way to reproduce it. Include `goat-herdr --version`, your OS and architecture, and the agent or program involved. Logs live in `~/.config/goat-herdr/` (`HERDR_LOG=goat_herdr=debug` gives more detail).

## Changing the code

1. **Agree on the change first** for anything larger than a small fix: open an issue describing the problem and the approach.
2. **Keep the change focused.** One problem per change; no unrelated refactors or formatting churn.
3. **Follow the project rules** in [`AGENTS.md`](AGENTS.md): the performance rules for render and PTY paths, the client/server compatibility rules, the code conventions, and the naming rules that keep `HERDR_*` and other compatibility identifiers unchanged.
4. **Test it.** Run `just check` (formatting, the full nextest suite, and maintenance scripts) and `cargo clippy --all-targets -- -D warnings`. Add or update tests that prove the change. Changes to terminal parsing, reflow, or replies must keep both the `crates/goat-vt` tests and the app's terminal tests passing.
5. **Update the docs** when user-facing behavior changes: the README and its identical copy `docs/next/README.md`, and the English and Japanese pages in `docs/next/website/src/content/docs/`.
6. **Commit messages** are lowercase conventional commits (`fix: ...`, `feat: ...`, `docs: ...`), with no emojis and no AI co-author lines.

## Coding agents

Coding agents are welcome. Have yours read [`AGENTS.md`](AGENTS.md) before it changes anything, and review and test its work before you submit it. You are responsible for the change either way.
