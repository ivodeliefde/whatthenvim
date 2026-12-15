# What the?! nvim

A Neovim plugin that looks up commands from a plain-English question.

Ask a question, and the matching commands appear in a sidebar. Nothing is
executed; you type the commands yourself.

```
What the?! how do I quit this thing?

 1  :wq  :q  :bd
    Close the buffer
    Save and quit with :wq, quit with :q, or close just this buffer with :bd.
```

## How it works

- `lua/whatthe/` opens a floating question bar and shows the answers in a
  right-hand sidebar. Your current window keeps focus, and the answers update
  as you type (a query takes about 20ms). Each result leads with its command,
  followed by the section title and one line of explanation. Commands written
  in Vim's key notation (`<C-W>H`, `<CR>`) get a plain-key line underneath
  (`Ctrl+W then H`, `Enter`). Press Enter on a result to open the matching
  `:help` section.
- `backend/` is a small Rust CLI that stores and searches entries in a local
  SQLite database (`~/.local/share/nvim/whatthe.db`). It runs offline and
  needs no server or account.
- The entries come from Neovim's own docs in your runtime: the user manual
  (`doc/usr_*.txt`), the user-facing reference manual (`change.txt`,
  `motion.txt`, `options.txt`, `windows.txt`, ...) and `quickref.txt`. They are indexed on first run and re-indexed when the docs change,
  for example after a Neovim upgrade.
- Search uses SQLite FTS5 full-text search, with fuzzy matching for typos and a
  small synonym list ("exit" also finds "quit").
- The plugin passes the current context (`buffer`, `dashboard`, `explorer`,
  `help`, `terminal`, `prompt`, `quickfix`) to the backend. For "close/quit
  this" questions it adds a hint for that context, such as `q` on the dashboard
  or `<Esc>` in a picker. In a terminal, "move the terminal left" means moving
  the current window (the manual's `Ctrl+W H`), and `:terminal` suggestions are
  pushed down unless you ask to open one. Questions with an explicit target
  ("close the window", "quit vim") get the regular search results.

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
`whatthe` binary for Linux or macOS from the latest release, so you don't need
a Rust toolchain. If no binary matches your platform or the download fails, it
falls back to `cargo build`, which needs Rust 1.85+.

To always build from source, use cargo as the build step:

```lua
build = "cargo build --release --locked --manifest-path backend/Cargo.toml",
```

Without lazy.nvim, run `bash scripts/install.sh` once in the plugin directory,
or download a `whatthe-*.tar.gz` from the
[latest release](https://github.com/ivodeliefde/whatthenvim/releases) and put
`whatthe` on your `PATH` (e.g. `~/.local/bin`).

## Configuration

```lua
require("whatthe").setup({
  bin = nil,    -- optional path to the `whatthe` binary
  db = nil,     -- optional SQLite database path
  docdir = nil, -- optional Neovim runtime doc directory (auto-detected)
  limit = 8,    -- maximum number of results
  keymap = "<leader>?",
})
```

## Usage

- Press the keymap (default `<leader>?`) or run `:WhatThe` and type a question.
  The sidebar answers while you type; Enter keeps the answers and closes the
  question bar.
- The question bar reopens with your last question filled in. Up and Down walk
  through the questions you asked this session.
- Completion popups are switched off in the question bar, so typing a
  plain-English question is not interrupted by command completion.
- In the sidebar: `j`/`k` (or Up/Down) jump from one suggestion to the next
  without stopping on its description lines, and `1`–`9` jump straight to that
  suggestion. Enter opens the matching `:help` section, Esc or `q` closes it.
  Nothing is inserted or copied for you: you type the command yourself, which
  is how you learn it.
- Press the keymap again to close the sidebar. Use `2<keymap>` to close it and
  ask a new question.
- The keymap, Esc or `Ctrl+C` closes the question bar.
- Run `:checkhealth whatthe` if no answers show up. It checks the backend
  binary, the doc directory, the database and the keymap, and runs a test query.

## Scope

- It suggests commands; it never runs them.
- It is not a chat assistant and does not generate configuration.
- It complements `:help` rather than replacing it.

## Releases

CI runs on every push. When the Rust backend changes and all tests pass, a new
patch release is tagged and built for Linux and macOS.

## License

MIT, see [LICENSE](LICENSE).
