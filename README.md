# WhizzleWord

The Word editor inside Whizzle Docs: a .docx document model, layout and editing engine, and the canvas editor
Whizzle embeds in a Docs page. The server uses the same document crates to read and edit docs.

This repository carries only the crates Whizzle uses, gathered from several open-source projects into one
workspace, and changed for Whizzle.

## Built on

WhizzleWord stands on other people's work. Thank you to:

| Project | Upstream | Revision | Here | License |
| --- | --- | --- | --- | --- |
| **WordCraft**, the word processor | [storytold/wordcraft](https://github.com/storytold/wordcraft) | `e862c6a` | `crates/`, `apps/wordcraft-web/`, `assets/` | MIT OR Apache-2.0 |
| **Craft libraries** (craft-libs) | [storytold/craft-libs](https://github.com/storytold/craft-libs) | `d73e274` | `craft/`, `vendor/krilla`, `vendor/linesweeper` | MIT OR Apache-2.0 |
| **egui**, through storytold's fork of [emilk/egui](https://github.com/emilk/egui) | [storytold/egui](https://github.com/storytold/egui) | `07c2053` | `egui/` | MIT OR Apache-2.0 |
| **winit**, through storytold's fork of [rust-windowing/winit](https://github.com/rust-windowing/winit) | [storytold/winit](https://github.com/storytold/winit) | `0dfcec0` | `vendor/winit` | Apache-2.0 |
| **winprint** | [storytold/winprint.rs](https://github.com/storytold/winprint.rs) | `64e7afd` | `vendor/craft-winprint-gdi` | MIT OR Apache-2.0 |
| **VectorCraft** geometry | [storytold/vectorcraft](https://github.com/storytold/vectorcraft) | `6b3a6b8` | `vendor/vectorcraft-geom`, `vendor/vectorcraft-pathops` | MIT OR Apache-2.0 |
| **HarfBuzz** subsetter | [storytold/harfbuzz](https://github.com/storytold/harfbuzz), from [harfbuzz/harfbuzz](https://github.com/harfbuzz/harfbuzz) | `f32ed1e` | `vendor/harfbuzz-subset-sys` | MIT (`COPYING-harfbuzz`) |

The copyright of that code stays with its authors. Their license texts and notices are kept in
`licenses/` (WordCraft's and Craft's `NOTICE` and `ATTRIBUTION.md`, with the third-party material they list)
and beside the crates that carry their own. Fonts in `assets/fonts` keep their own licenses, listed in
WordCraft's attribution.

Crates from those projects keep their names (`wordcraft-*`, `craft-*`, `egui`), so where a file came from stays
easy to trace. Files changed for Whizzle are recorded in this repository's history: the first commit imports the
upstream code, changed only to make it one workspace (its manifests and HarfBuzz's place), and later commits are
ours.

## What changed from upstream

- One workspace: Craft, egui and the forks are path dependencies here instead of git dependencies, with test-only
  and unused optional dependencies removed, so nothing is fetched from the upstream repositories.
- `harfbuzz-subset-sys` carries HarfBuzz's `src/` in `harfbuzz-src/`.
- Embedding: `crates/ui-egui/src/embed.rs` and `apps/wordcraft-web` let a host page that draws its own toolbars
  ask for the pages alone (no title bar, ribbon, screen bar or status bar), in the host's colours or over a
  transparent background, with the canvas pinned to the page. The host drives the editor through Craft's page
  command API.
- Rulers in inches, with the ruler ticks and numbers drawn to match Whizzle's ribbon (`craft-pages`, `craft-text`,
  `craft-ui-canvas`, `craft-ui-contract`).
- egui's web painter draws with premultiplied alpha, so the canvas composes cleanly over the page.
- OpenDocument Text, LaTeX and spreadsheet recipient lists are behind the `odt`, `latex` and `sheet` features of
  `wordcraft-formats`, off in the web editor, which refuses those files with an error.
- The `web` build profile is tuned for size: one codegen unit, full LTO, `opt-level = "s"`, and no symbol or name
  sections.

## Building the web editor

```sh
scripts/build-web.sh          # wasm build + wasm-bindgen into dist/web
scripts/release-web.sh        # publish dist/web as release web-<commit>; prints the pin for Whizzle
```

Whizzle pins a release in `apps/desktop/whizzleword.json` and fetches it with `apps/desktop/scripts/fetch-whizzleword.mjs`.
To try a local build in Whizzle, run `node scripts/fetch-whizzleword.mjs --local ~/whizzleword/dist/web` there.

## License

WhizzleWord is licensed, like the projects it builds on, under the MIT License or the Apache License 2.0, at
your option (`LICENSE-MIT`, `LICENSE-APACHE`).
