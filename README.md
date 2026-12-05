# BottleBook

BottleBook is a macOS Markdown editor and personal knowledge workspace built in Rust with GPUI. It is an independent fork of [Zed](https://github.com/zed-industries/zed), based on [v1.29.2](https://github.com/zed-industries/zed/releases/tag/v1.29.2).

## What I'm building

- Edit Markdown in place, with formatted headings, tables, code blocks, math, and diagrams.
- Navigate a local note library with wiki links, backlinks, an outline, and a local graph.
- Keep plain Markdown files as the source of truth. Previews and indexes are derived from the text, and the editor checks for conflicting disk changes before saving.

## Build on macOS

Use the Rust toolchain pinned in `rust-toolchain.toml` and the prerequisites in [Zed's macOS development guide](https://zed.dev/docs/development/macos).

```sh
cargo build --profile release-fast --locked -p zed --bin bottlebook --features gpui_platform/runtime_shaders
```

This is a development snapshot, not a packaged release. The source retains Zed's upstream notices and license files: [GPL](LICENSE-GPL) and [Apache](LICENSE-APACHE). See the source and crate metadata for applicable terms.
