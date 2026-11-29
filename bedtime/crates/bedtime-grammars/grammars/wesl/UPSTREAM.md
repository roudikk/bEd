# tree-sitter-wesl

WGSL (the WebGPU Shading Language) with WESL's extensions, from the
`tree-sitter-wesl` 0.1.0 crate (crates.io), its generated parser, scanner
and queries as published. bEd uses it for `.wgsl` and `.wesl` files.

| | |
|---|---|
| **Repository** | https://github.com/webgpu-tools/tree-sitter-wesl (the crate's metadata names `tree-sitter/tree-sitter-wesl`, which doesn't exist) |
| **Commit** | `6d64eb832bdce3a48594a1cd9737294ea15d2c17` (the crate's `.cargo_vcs_info.json`) |
| **License** | MIT or Apache-2.0, at your option; portions of `grammar.js` and `src/scanner.c` from gpuweb's tree-sitter-wgsl under the W3C Software and Document License, Copyright (c) 2025 World Wide Web Consortium |

The crate doesn't ship its license files: `LICENSE-MIT`, `LICENSE-APACHE` and
`LICENSE-W3C.md` here are the repository's, at that commit.

Changes: `tree_sitter_*` symbols prefixed with `bed_` (as every bundled
grammar), the parser gzip-compressed. The queries under `queries/nvim/` aren't
bundled (Neovim's predicates).
