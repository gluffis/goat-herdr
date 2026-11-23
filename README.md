# goat-herdr

<p align="center">
  <img src="assets/logo.png" alt="herdr" width="100" />
</p>

<p align="center">
  <a href="#install">install</a> · <a href="#whats-different-in-this-fork">what's different</a> · <a href="#todo">todo</a> · <a href="https://herdr.dev/docs/">docs</a> · <a href="https://github.com/herdrdev/herdr">upstream herdr</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-666666?labelColor=333333" alt="Apache 2.0 license" /></a>
</p>

---

goat-herdr is a fork of [herdr](https://github.com/herdrdev/herdr), the terminal runtime for coding agents. It has its own pure-Rust terminal engine and ships as a Debian package.

**the runtime your coding agents live on.**

- **detach without stopping work** — herdr keeps terminals running in a background server when you close the client or lose your SSH connection. after a server or machine restart, herdr restores the saved layout and can resume supported agent sessions; the original processes do not survive. [session state →](https://herdr.dev/docs/session-state/)
- **several machines, one window** — keep local work and saved ssh machines together, with a combined agent list and independent reconnects. [remote machines →](https://herdr.dev/docs/connecting-machines/)
- **never hunt for the stuck one** — every pane is marked working, blocked, or idle. when an agent stops and needs an answer, goat-herdr says so.
- **agent-native** — agents drive herdr through the cli and socket api: they can spawn panes, prompt each other, and wait until another agent is genuinely blocked. [agent skill →](https://herdr.dev/docs/agent-skill/)
- **runs what you already run** — claude code, codex, cursor, opencode, grok and the rest. herdr doesn't wrap or replace them; it owns their terminals. building an agent? [add herdr support →](https://herdr.dev/docs/add-herdr-support/)
- **keyboard and mouse, both first-class** — tmux-style prefix keys *and* click, drag, split. pick per moment, not per tool.
- **plugins** — extend panes and workflows. [browse the marketplace →](https://herdr.dev/plugins/)
- **one rust binary, no electron** — runs in whatever terminal you already use.

---

## what's different in this fork

- **pure-Rust terminal engine.** Upstream herdr's terminal emulator is built from Ghostty's Zig library. This fork replaces it with a Rust engine in [`crates/goat-vt`](crates/goat-vt): VT parser, grid, scrollback, reflow, text export, and key/mouse encoding ported from Ghostty. Building needs only Rust and a C linker.
- **tuned for speed and memory.** 8-byte cells, shared style and hyperlink tables, render updates that copy only changed rows, and idle-time scrollback compaction (about 2.5× smaller). The release profile uses fat LTO with one codegen unit.
- **Debian packages.** [`packaging/debian/build-deb.sh`](packaging/debian/build-deb.sh) builds a binary `.deb` for the host architecture, with shell completions for bash, zsh, and fish.
- **its own name: `goat-herdr`.** The binary, the Debian package, and the config folder (`~/.config/goat-herdr`) are named `goat-herdr`, so it installs next to upstream herdr without sharing sessions. Environment variables keep their `HERDR_` names, so agent integrations and plugins written for herdr still work.
- **no self-update.** `goat-herdr update` and the background update check are off, and remote machines never get an upstream binary downloaded. Upstream releases are a different build, so upgrade by rebuilding or installing a newer package.
- **English and Japanese docs only.** The Simplified Chinese translations were removed.

**Tested on:** Debian 13 (trixie) amd64 and arm64 (Raspberry Pi 5), and macOS on Apple Silicon.

## todo

Things upstream herdr supports that this build skipped or simplified.

**Missing features**

- [ ] **Kitty graphics protocol.** Inline images in panes: image upload (direct, file, temp file, shared memory), PNG decoding, placements, Unicode placeholders, and passing image files through to clients. Uploads are currently parsed and discarded. 14 app tests and 7 engine tests fail or are ignored until this lands.
- [ ] **Prompt redraw on resize.** With OSC 133 shell integration, Ghostty clears prompt lines on resize when the shell redraws its prompt. This build only records which rows are prompts.
- [ ] **Protected cells.** DECSCA, plus erase commands (DECSED/DECSEL) that leave protected cells alone.
- [ ] **Reverse wrap (DEC modes 45 and 1045).** The modes can be set, but Backspace never wraps to the previous line.
- [ ] **tmux control mode.** The DCS tmux protocol is not parsed.
- [ ] **Window title stack.** Push and pop title (`CSI 22/23 t`) are ignored. goat-herdr reads titles from the raw output stream, so titles still work.
- [ ] **X11 color names.** OSC 4/10/11/12 accept only `rgb:` and `#` color specs, not names like `red`.
- [ ] **Full DECRQSS replies.** The SGR query always answers `0m` instead of the current attributes. Only `m`, `r`, and ` q` are answered.
- [ ] **Hyperlink IDs.** OSC 8 links are grouped by URI only; the `id=` parameter is ignored.
- [ ] **132-column mode (DECCOLM).** Only the screen clear is emulated; the width does not change.
- [ ] **Mode 2033 (report visibility).** The mode can be set but nothing is reported.

**Simplified behavior**

- [ ] **Unicode tables.** Character widths and grapheme breaks come from the `unicode-width` and `unicode-segmentation` crates instead of Ghostty's generated tables, with a few overrides (halfwidth voiced marks). Rare emoji and variation-selector cases may measure differently.
- [ ] **Scrollback compression.** Ghostty compresses cold scrollback pages; this build only trims rows to their content. Real block compression would cut memory further.
- [ ] **Scrollback byte budget.** Rows are counted at their real size, so the same limit holds more lines than upstream. A floor of two "pages" of history is kept to match upstream's minimum.

**Platform and tooling**

- [ ] **Windows.** Not built or tested. `track_row` (used by the Windows recent-output fallback) is a simplified stub, but `just windows-lint` (Windows-target clippy, no SDK needed) passes.
- [ ] **Performance comparison.** No benchmark against upstream herdr yet (`just bench-render-scale`, `just bench-release-smoke`).
- [ ] **Live agent detection smoke tests.** Not yet run against real agents with this engine.
- [ ] **Docs build checks.** `versions.mjs check` and the Bun docs tests have not been run (they need Node and Bun).

**Tests changed for this build**

- Two scrollback tests (`max_scrollback_limit_bytes_retains_more_history_for_larger_limits`, `deep_scrollback_resize_preserves_unicode_and_hyperlinks`) were scaled up because compact rows fit more history in the same byte budget.
- `tests/support/terminal_screen.rs` and the word-selection budget test now use the Rust engine instead of the old C API.
- Tests that only exercised the C binding (build info, raw clipboard callbacks, native source callbacks, PNG forwarding) were removed.

## install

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

run your agents, split panes, walk away. `ctrl+b q` detaches, `goat-herdr` reattaches. [quick start →](https://herdr.dev/docs/quick-start/)

## docs

Usage is the same as upstream herdr except for the command name: type `goat-herdr` wherever the upstream documentation says `herdr`. Fork-specific docs live in [`docs/next/website`](docs/next/website/src/content/docs) (for example the [install page](docs/next/website/src/content/docs/install.mdx)). Upstream documentation: [quick start](https://herdr.dev/docs/quick-start/) · [concepts](https://herdr.dev/docs/concepts/) · [supported agents](https://herdr.dev/docs/agents/) · [keyboard](https://herdr.dev/docs/keyboard/) · [configuration](https://herdr.dev/docs/configuration/) · [session state](https://herdr.dev/docs/session-state/) · [connecting machines](https://herdr.dev/docs/connecting-machines/) · [remote](https://herdr.dev/docs/persistence-remote/) · [integrations](https://herdr.dev/docs/integrations/) · [add herdr support to your agent](https://herdr.dev/docs/add-herdr-support/) · [plugins](https://herdr.dev/docs/plugins/) · [socket api](https://herdr.dev/docs/socket-api/)

Where this fork behaves differently, this README takes precedence.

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
