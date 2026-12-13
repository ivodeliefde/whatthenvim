# whatthe.nvim

Neovim plugin: ask a natural-language question, get matching nvim commands to memorize/type (nothing is executed).

## How it works

- `lua/whatthe/` asks via `vim.ui.input` and shows results in a small reusable
  right-hand sidebar (code window keeps focus; `q`/`Esc` in the sidebar closes it; on the dashboard the sidebar takes focus, since `q` there would quit nvim).
  Default keymap: `<leader>?`, command: `:WhatThe`.
- `backend/` is a small Rust CLI that stores/searches Q&A entries in a local SQLite DB (`~/.local/share/nvim/whatthe.db`).
- On first run the backend reads Neovim's user manual (`doc/usr_*.txt` from your nvim runtime, e.g. `:help usr_03.txt`) and indexes sections into SQLite for querying.
- The plugin passes the current UI context (`buffer`, `dashboard`, `explorer`, `help`, `terminal`, `prompt`, `quickfix`) to the backend. For "close/quit this" questions the backend prepends a context-specific hint: `q` on the dashboard/explorer, `:q` in help, `<C-\><C-n>` + `:q` in a terminal, `<Esc>` in a picker, `:wq`/`:q`/`:bd` in a normal buffer. Explicit targets ("close the window", "quit vim") skip the hint.

## Install (lazy.nvim, builds the backend for you)

```lua
{
  "ivodeliefde/whatthenvim",
  build = "cargo build --release --locked --manifest-path backend/Cargo.toml",
  config = function()
    require("whatthe").setup({ keymap = "<leader>wt" })
  end,
}
```

Needs a Rust toolchain (1.85+) once, to compile the backend.

### No Rust? Use a release binary

Grab `whatthe-linux-x86_64.tar.gz` / `whatthe-macos-*.tar.gz` from the
[latest release](https://github.com/ivodeliefde/whatthenvim/releases), extract
`whatthe` somewhere on your `PATH` (e.g. `~/.local/bin`), and drop the `build`
line from the spec. Same plugin source, no compilation.

## Config

```lua
require("whatthe").setup({
  bin = nil,    -- optional explicit path to `whatthe` binary
  db = nil,     -- optional sqlite db path
  docdir = nil, -- optional nvim runtime doc dir (auto-detected)
  limit = 8,
  keymap = "<leader>?",
})
```

In the prompt: type a question, press Enter. `q`/`Esc` closes.

## License

MIT — see [LICENSE](LICENSE).
