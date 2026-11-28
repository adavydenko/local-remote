# AGENTS.md

## Cursor Cloud specific instructions

The VM ships with Node, Python, Go, and Rust toolchains preinstalled.

### `remote-desktop-poc/` (Rust workspace)

- System packages: `sudo apt install g++ libstdc++-14-dev libxkbcommon-dev libxkbcommon-x11-dev gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64`
  (clang is the default `cc` and links against GCC 14's libstdc++).
- Build: `cd remote-desktop-poc && cargo build --release`
- Test: `cargo test -p proto`; lint: `cargo clippy --release`
- Windows compile check: `rustup target add x86_64-pc-windows-gnu && cargo check --target x86_64-pc-windows-gnu -p host -p client`
- Run and benchmark: see `remote-desktop-poc/README.md` (host captures an Xvfb display, client renders on `:1`).
- Tile-vs-H.264 study: `bench/tilestudy.sh <typing|barcode|scroll|drag|motion>` (captures `:2`).
- The kernel has no `tc` qdisc modules (netem/tbf); use `target/release/netem` for WAN emulation.
