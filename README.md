# What the?! nvim

**Neovim plugin for the moment you think "what the… how do I even do this?"**

Ask in plain English, get the matching commands back in a quiet sidebar, then
type them yourself like a grown-up. Nothing is executed. Nothing is judged.

```
What the?! how do I quit this thing?

Close the buffer
  Save and quit with :wq, quit with :q, or close just this buffer with :bd.
  :wq  :q  :bd
```

## How it works (roughly)

- `lua/whatthe/` opens a small floating question bar ("What the?! ") and shows
  answers in a quiet right-hand sidebar. Your current window keeps focus, so you
  can read the hint and apply it without losing your place. One press of the
  keymap closes the sidebar (and leaves it closed); press it again to ask a new
  question, or use `2<keymap>` to close and re-ask in one go. The same key also
  dismisses the question bar if you opened it by mistake. Default keymap:
  `<leader>?`, command: `:WhatThe`. Both are configurable.
- `backend/` is a tiny Rust CLI that stores and searches Q&A entries in a local
  SQLite DB (`~/.local/share/nvim/whatthe.db`). No server, no account, no
  telemetry, no "AI" bill.
- On first run it reads Neovim's own user manual (`doc/usr_*.txt` from your
  runtime, e.g. `:help usr_03.txt`) plus a few reference files (`change.txt`,
  `motion.txt`, `options.txt`, `index.txt`, `quickref.txt`) and indexes the
  sections into SQLite. So the answers come from the docs you already have
  installed, not from a hallucinating oracle. The index is built once; delete
  `~/.local/share/nvim/whatthe.db` to rebuild it after a Neovim upgrade.
- Search is FTS5 (real SQLite full-text search) plus fuzzy matching and a
  hand-written synonym map, because "splitt window" and "split window" mean the
  same thing and you shouldn't be punished for a typo.
- The plugin tells the backend where you are (`buffer`, `dashboard`, `explorer`,
  `help`, `terminal`, `prompt`, `quickfix`). For "close/quit this" questions it
  prepends a context-specific hint: `q` on the dashboard/explorer, `:q` in help,
  `<C-\><C-n>` + `:q` in a terminal, `<Esc>` in a picker, `:wq`/`:q`/`:bd` in a
  normal buffer. Explicit targets ("close the window", "quit vim") skip the hint
  and get the real answer.

## Install (lazy.nvim)

```lua
{
  "ivodeliefde/whatthenvim",
  build = "bash scripts/install.sh",
  config = function()
    require("whatthe").setup({ keymap = "<leader>wt" })
  end,
}
```

`scripts/install.sh` runs on install and update. It downloads the prebuilt
`whatthe` binary for your Linux/macOS machine from the latest release, so you
don't need a Rust toolchain. If there is no matching binary (or the download
fails), it falls back to `cargo build` and asks for Rust 1.85+.

Prefer to compile everything yourself? Point `build` at cargo instead:

```lua
build = "cargo build --release --locked --manifest-path backend/Cargo.toml",
```

Not using lazy.nvim? Run `bash scripts/install.sh` once in the plugin directory,
or grab a `whatthe-*.tar.gz` from the
[latest release](https://github.com/ivodeliefde/whatthenvim/releases), extract
`whatthe` somewhere on your `PATH` (e.g. `~/.local/bin`), and skip the install
step entirely.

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

In the prompt: type a question, press Enter. The keymap (`<leader>?` by default)
or `:WhatThe` closes the sidebar; press it again to ask something new, or
`2<keymap>` to close and re-ask in one go. The same key dismisses an open prompt.
One key, one habit.

## What it is not

- Not a command runner. It suggests; you decide.
- Not a chat bot. It won't write your whole config while you watch.
- Not a replacement for `:help`. Think of it as `:help` with a search bar and a
  friendly face.

## Releases

CI runs on every push. When the Rust backend changes and all tests pass, a new
patch release is tagged and built for Linux and macOS automatically.

## License

MIT — see [LICENSE](LICENSE). Go wild, but maybe don't blame us for `:wq` on a
read-only file.
