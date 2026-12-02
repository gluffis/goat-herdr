# goat-herdr

<p align="center">
  <img src="assets/logo.png" alt="goat-herdr" width="100" />
</p>

<p align="center">
  <a href="#install">install</a> · <a href="#whats-different-in-this-fork">what's different</a> · <a href="#todo">todo</a> · <a href="docs/next/website/src/content/docs/index.mdx">docs</a> · <a href="https://github.com/herdrdev/herdr">upstream herdr</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-666666?labelColor=333333" alt="Apache 2.0 license" /></a>
</p>

---

goat-herdr is a fork of [herdr](https://github.com/herdrdev/herdr), the terminal runtime for coding agents. It has its own pure-Rust terminal engine and ships as Debian packages and a macOS installer.

**the runtime your coding agents live on.**

- **detach without stopping work** — goat-herdr keeps terminals running in a background server when you close the client or lose your SSH connection. after a server or machine restart, goat-herdr restores the saved layout and can resume supported agent sessions; the original processes do not survive. [session state →](docs/next/website/src/content/docs/session-state.mdx)
- **several machines, one window** — keep local work and saved ssh machines together, with a combined agent list and independent reconnects. [remote machines →](docs/next/website/src/content/docs/connecting-machines.mdx)
- **never hunt for the stuck one** — every pane is marked working, blocked, or idle. when an agent stops and needs an answer, goat-herdr says so.
- **agent-native** — agents drive goat-herdr through the cli and socket api: they can spawn panes, prompt each other, and wait until another agent is genuinely blocked. [agent skill →](docs/next/website/src/content/docs/agent-skill.mdx)
- **runs what you already run** — claude code, codex, cursor, opencode, grok and the rest. goat-herdr doesn't wrap or replace them; it owns their terminals. building an agent? [add goat-herdr support →](docs/next/website/src/content/docs/add-herdr-support.mdx)
- **keyboard and mouse, both first-class** — tmux-style prefix keys *and* click, drag, split. pick per moment, not per tool.
- **plugins** — extend panes and workflows; plugins written for herdr work unchanged. [plugins →](docs/next/website/src/content/docs/plugins.mdx) · [upstream marketplace →](https://herdr.dev/plugins/)
- **one rust binary, no electron needed** — runs in whatever terminal you already use. an optional desktop app lives in [`gui/`](gui/).

---

## what's different in this fork

- **pure-Rust terminal engine.** Upstream herdr's terminal emulator is built from Ghostty's Zig library. This fork replaces it with a Rust engine in [`crates/goat-vt`](crates/goat-vt): VT parser, grid, scrollback, reflow, text export, and key/mouse encoding ported from Ghostty. Building needs only Rust and a C linker.
- **tuned for speed and memory.** 8-byte cells, shared style and hyperlink tables, render updates that copy only changed rows, and idle-time scrollback compaction (about 2.5× smaller). The release profile uses fat LTO with one codegen unit.
- **Debian packages.** [`packaging/debian/build-deb.sh`](packaging/debian/build-deb.sh) builds a binary `.deb` for the host architecture, with shell completions for bash, zsh, and fish. [`packaging/debian/build-gui-deb.sh`](packaging/debian/build-gui-deb.sh) (`just gui-dist`) builds the optional desktop app as a separate `goat-herdr-gui` package. On a Mac, [`packaging/macos/build-pkg.sh`](packaging/macos/build-pkg.sh) builds a `.pkg` installer with the command and the desktop app.
- **its own name: `goat-herdr`.** The binary, the Debian package, and the config folder (`~/.config/goat-herdr`) are named `goat-herdr`, so it installs next to upstream herdr without sharing sessions. Environment variables keep their `HERDR_` names, so agent integrations and plugins written for herdr still work.
- **no self-update.** `goat-herdr update` and the background update check are off, and remote machines never get an upstream binary downloaded. Upstream releases are a different build, so upgrade by rebuilding or installing a newer package.
- **English and Japanese docs only.** The Simplified Chinese translations were removed.
- **optional desktop GUI.** [`gui/`](gui/) is an Electron app that shows the local server and saved SSH machines side by side in one window. It talks to each server through `goat-herdr gui-bridge`, which speaks the same client protocol as the TUI, so servers need no changes.

**Tested on:** Debian 13 (trixie) amd64 and arm64 (Raspberry Pi 5), and macOS on Apple Silicon.

## todo

Things upstream herdr supports that this build skipped or simplified.

**Simplified behavior**

- [ ] **Scrollback byte budget.** Rows are counted at their real size, so the same limit holds more lines than upstream. A floor of two "pages" of history is kept to match upstream's minimum.

**Platform and tooling**

- [ ] **Windows.** Not built or tested. `just windows-lint` (Windows-target clippy, no SDK needed) passes.
- [ ] **Live agent detection smoke tests.** Claude Code, Codex, opencode, Qwen Code, Kilo, and Cline pass (idle, working, and blocked); pi passes idle and working (it has no permission prompts). Gemini, GitHub Copilot, and the other agents that need an account have not been tested with this engine.

**Later**

Upstream features deferred for now:

- [ ] **tmux control mode.** The DCS tmux protocol is not parsed.

**Tests changed for this build**

- Two scrollback tests (`max_scrollback_limit_bytes_retains_more_history_for_larger_limits`, `deep_scrollback_resize_preserves_unicode_and_hyperlinks`) were scaled up because compact rows fit more history in the same byte budget.
- `tests/support/terminal_screen.rs` and the word-selection budget test now use the Rust engine instead of the old C API.
- Tests that only exercised the C binding (build info, raw clipboard callbacks, native source callbacks, PNG forwarding) were removed.

## install

### prebuilt packages

Every [release](https://github.com/gluffis/goat-herdr/releases) has Debian packages for amd64 and arm64 (`goat-herdr` and the optional desktop app `goat-herdr-gui`) and macOS installers for Apple Silicon and Intel, with a `SHA256SUMS` file.

```bash
sudo apt install ./goat-herdr_*_amd64.deb ./goat-herdr-gui_*_amd64.deb   # Debian 13
sudo installer -pkg goat-herdr-*-macos-arm64.pkg -target /               # macOS 12 or later
```

The macOS installer puts `goat-herdr` in `/usr/local/bin` and the desktop app in Applications. It is not signed with an Apple Developer ID, so double-clicking it needs one approval in System Settings › Privacy & Security; the [desktop app page](docs/next/website/src/content/docs/desktop-app.mdx) has the details.

### Debian package

Build the package on the Debian machine you're installing on (amd64 or arm64):

```bash
packaging/debian/build-deb.sh
sudo apt install ./target/debian/goat-herdr_*.deb
```

The package installs `/usr/bin/goat-herdr` and depends only on `libc6` and `libgcc-s1`. Remove it with `sudo apt purge goat-herdr`.

### from source

```bash
cargo build --release
./target/release/goat-herdr
```

then start it where the work lives:

```bash
goat-herdr
```

run your agents, split panes, walk away. `ctrl+b q` detaches, `goat-herdr` reattaches. [quick start →](docs/next/website/src/content/docs/quick-start.mdx)

## docs

The documentation for this fork lives in [`docs/next/website`](docs/next/website/src/content/docs/index.mdx), in English and Japanese: [install](docs/next/website/src/content/docs/install.mdx) · [quick start](docs/next/website/src/content/docs/quick-start.mdx) · [concepts](docs/next/website/src/content/docs/concepts.mdx) · [supported agents](docs/next/website/src/content/docs/agents.mdx) · [keyboard](docs/next/website/src/content/docs/keyboard.mdx) · [configuration](docs/next/website/src/content/docs/configuration.mdx) · [session state](docs/next/website/src/content/docs/session-state.mdx) · [connecting machines](docs/next/website/src/content/docs/connecting-machines.mdx) · [remote](docs/next/website/src/content/docs/persistence-remote.mdx) · [desktop app](docs/next/website/src/content/docs/desktop-app.mdx) · [integrations](docs/next/website/src/content/docs/integrations.mdx) · [add goat-herdr support to your agent](docs/next/website/src/content/docs/add-herdr-support.mdx) · [plugins](docs/next/website/src/content/docs/plugins.mdx) · [cli reference](docs/next/website/src/content/docs/cli-reference.mdx) · [socket api](docs/next/website/src/content/docs/socket-api.mdx) · [troubleshooting](docs/next/website/src/content/docs/troubleshooting.mdx)

Usage matches upstream herdr apart from the command name and the differences listed above, so [herdr.dev/docs](https://herdr.dev/docs/) also applies if you type `goat-herdr` wherever it says `herdr`. Where they disagree, this fork's docs take precedence.

## development

Requirements: [rustup](https://rustup.rs) (the pinned toolchain in `rust-toolchain.toml` installs automatically) and a C linker (`build-essential` on Debian).

```bash
git clone git@github.com:gluffis/goat-herdr.git
cd goat-herdr
cargo build --release

just test        # unit tests
just check       # formatting, tests, and maintenance checks
```

If you are an AI agent working on this repository, read [`AGENTS.md`](./AGENTS.md) before making changes.

## credits

goat-herdr is built on [herdr](https://github.com/herdrdev/herdr) by its authors and contributors. The terminal engine ports behavior from [Ghostty](https://github.com/ghostty-org/ghostty). Upstream's past sponsors and backers are listed in [SPONSORS.md](./SPONSORS.md).

## license

Licensed under the [Apache License 2.0](LICENSE), like upstream herdr.
