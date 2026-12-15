local M = {}

M.config = {
  -- path to the whatthe binary; default: look next to this plugin, then on PATH
  bin = nil,
  db = nil, -- defaults to $HOME/.local/share/nvim/whatthe.db
  docdir = nil, -- optional nvim runtime doc dir (auto-detected)
  limit = 8,
  keymap = "<leader>?",
}

local function plugin_root()
  local src = debug.getinfo(1, "S").source:sub(2)
  -- src = .../lua/whatthe/init.lua
  return vim.fn.fnamemodify(src, ":h:h:h")
end

local function find_bin()
  if M.config.bin and M.config.bin ~= "" then return M.config.bin end
  local root = plugin_root()
  local candidates = {
    root .. "/backend/target/release/whatthe",
    root .. "/backend/target/debug/whatthe",
    "whatthe",
  }
  for _, p in ipairs(candidates) do
    if vim.fn.executable(p) == 1 then return p end
  end
  return candidates[2] -- default to debug path for a clear error message
end

local function current_context()
  local bt = vim.bo.buftype
  if bt == "terminal" then return "terminal" end
  if bt == "prompt" then return "prompt" end
  if bt == "quickfix" then return "quickfix" end
  local ft = vim.bo.filetype
  if ft == "help" then return "help" end
  if ft == "lazy" or ft == "snacks_dashboard" or ft == "dashboard" or ft == "alpha" or ft == "starter" or ft == "ministarter" then
    return "dashboard"
  end
  if ft == "NvimTree" or ft == "neo-tree" or ft == "oil" or ft == "netrw" or ft == "minifiles" or ft == "fern" then
    return "explorer"
  end
  return "buffer"
end

local function docdir()
  local d = M.config.docdir
  if not d or d == "" then
    local rt = vim.env["VIMRUNTIME"]
    if rt and rt ~= "" then d = rt .. "/doc" end
  end
  if d and d ~= "" then return d end
end

local function db_path()
  if M.config.db and M.config.db ~= "" then return M.config.db end
  local env = vim.env["WHATTHE_DB"]
  if env and env ~= "" then return env end
  return vim.fn.expand("~/.local/share/nvim/whatthe.db")
end

local function query_cmd(bin, query, context)
  local cmd = { bin, "--limit", tostring(M.config.limit) }
  if M.config.db and M.config.db ~= "" then
    table.insert(cmd, "--db")
    table.insert(cmd, M.config.db)
  end
  local dir = docdir()
  if dir then
    table.insert(cmd, "--docdir")
    table.insert(cmd, dir)
  end
  table.insert(cmd, "--context")
  table.insert(cmd, context)
  table.insert(cmd, query)
  return cmd
end

-- turns a finished vim.system() result into (results, err)
local function decode_response(obj)
  if obj.code ~= 0 then
    return nil, (obj.stderr and obj.stderr ~= "" and obj.stderr) or ("whatthe exited " .. tostring(obj.code))
  end
  local ok, decoded = pcall(vim.json.decode, obj.stdout)
  if not ok or type(decoded) ~= "table" then
    return nil, "bad response from whatthe: " .. tostring(obj.stdout)
  end
  if not decoded.ok then return nil, decoded.error or "unknown error" end
  return decoded.results or {}, nil
end

local function run_query(query, context, cb)
  local bin = find_bin()
  if vim.fn.executable(bin) ~= 1 then
    cb(nil, "whatthe binary not found. Build it: cd " .. plugin_root() .. "/backend && cargo build --release")
    return
  end
  vim.system(query_cmd(bin, query, context), { text = true }, function(obj)
    vim.schedule(function() cb(decode_response(obj)) end)
  end)
end

-- used by :checkhealth whatthe
M._health = {
  plugin_root = plugin_root,
  find_bin = find_bin,
  docdir = docdir,
  db_path = db_path,
  query_cmd = query_cmd,
  decode_response = decode_response,
}

-- Turn Vim's key notation (<C-W>H, <CR>, ...) into something a newer user can read and press.
local key_names = {
  cr = "Enter", esc = "Esc", bs = "Backspace", tab = "Tab", space = "Space", del = "Delete",
  up = "Up", down = "Down", left = "Left", right = "Right", home = "Home", ["end"] = "End",
  pageup = "PageUp", pagedown = "PageDown",
}
local key_mods = { C = "Ctrl", S = "Shift", M = "Alt", A = "Alt" }

local function plain_key(spec)
  local mods, rest = {}, spec
  while true do
    local mod, r = rest:match("^([CSMA])%-(.+)$")
    if not mod then break end
    table.insert(mods, key_mods[mod])
    rest = r
  end
  local name = key_names[rest:lower()]
  if not name then
    if rest:lower() == "leader" then
      name = "leader"
    elseif #rest == 1 then
      name = rest
    else
      return nil
    end
  end
  if #mods > 0 then
    if #name == 1 then name = name:upper() end
    return table.concat(mods, "+") .. "+" .. name
  end
  return name
end

local function plain_command(cmd)
  if not cmd:find("<[^>]+>") then return nil end
  local steps = {}
  local i = 1
  while i <= #cmd do
    local s, e = cmd:find("<([^>]+)>", i)
    local literal = cmd:sub(i, (s or #cmd + 1) - 1)
    if literal ~= "" then
      if literal:find("%s") or literal:sub(1, 1) == ":" then
        table.insert(steps, literal)
      else
        for ch in literal:gmatch(".") do table.insert(steps, ch) end
      end
    end
    if not s then break end
    local plain = plain_key(cmd:sub(s + 1, e - 1))
    if not plain then return nil end
    table.insert(steps, plain)
    i = e + 1
  end
  return #steps > 0 and table.concat(steps, " then ") or nil
end

-- manual prose uses |tag| for help links; the pipes are noise in a narrow sidebar
local function readable(s)
  return (s:gsub("|([^|]+)|", "%1"))
end

local function render_results(buf, results)
  local lines = {}
  local sources = {} -- per line, so <CR> anywhere on a result opens its help
  local starts = {} -- first line of each result block, for j/k and numeric jumps
  local highlights = {} -- {line, col_start, col_end, hl}
  local function add(text, hl, src)
    -- nvim_buf_set_lines rejects items containing newlines
    for part in tostring(text):gmatch("[^\n]+") do
      table.insert(lines, part)
      table.insert(sources, src or "")
      if hl then table.insert(highlights, { #lines - 1, 0, -1, hl }) end
    end
  end

  if #results == 0 then
    add("  No matches. Try different words (e.g. \"quit\", \"split\", \"search replace\").", "Comment")
  else
    for i, r in ipairs(results) do
      local src = r.source or ""
      -- stored questions are "Chapter - Section"; the section alone reads better
      local title = readable((r.question or ""):gsub("^.- %- ", "", 1))
      local cmds = r.commands or {}
      starts[i] = #lines + 1
      if #cmds > 0 then
        -- the command is what you came for, so it leads the block
        add(string.format(" %d  %s", i, table.concat(cmds, "  ")), "Title", src)
        local plain, seen = {}, {}
        for _, cmd in ipairs(cmds) do
          local p = plain_command(cmd)
          if p and not seen[p] then
            seen[p] = true
            table.insert(plain, p)
          end
        end
        if #plain > 0 then
          -- plain keys are the second thing you read; keep them at normal contrast
          add("    " .. table.concat(plain, "  ·  "), nil, src)
        end
        add("    " .. title, nil, src)
      else
        add(string.format(" %d  %s", i, title), "Title", src)
      end
      -- the manual sections are long; show only the first sentence, <CR> opens the full help
      local first = (r.answer or ""):match("^(.-)\n%s*\n") or r.answer or ""
      first = readable(vim.trim(first:gsub("%s+", " ")))
      first = first:match("^(.-[.!?])%s") or first
      if #first > 78 then first = first:sub(1, 75) .. "..." end
      -- descriptions stay brighter than colourscheme Comment, which is faint on light themes
      add("    " .. first, nil, src)
      if i < #results then add("") end
    end
    add("")
    add("  j/k move · 1-9 jump · Enter: help · Esc: close", "Comment")
  end
  vim.b[buf].whatthe_sources = sources
  vim.b[buf].whatthe_starts = starts
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  local ns = vim.api.nvim_create_namespace("whatthe")
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, h in ipairs(highlights) do
    pcall(vim.api.nvim_buf_set_extmark, buf, ns, h[1], h[2], { end_col = h[3], hl_group = h[4] })
  end
  -- a fresh set of answers starts at the first one
  local win = vim.fn.bufwinid(buf)
  if win ~= -1 and vim.api.nvim_win_is_valid(win) then
    pcall(vim.api.nvim_win_set_cursor, win, { starts[1] or 1, 0 })
  end
end

-- Results live in a single right-hand sidebar: code stays visible and focused.
local state = { win = nil, buf = nil, augroup = vim.api.nvim_create_augroup("whatthe", { clear = true }) }

local function close_sidebar()
  local win = state.win
  state.win, state.buf = nil, nil
  if win and vim.api.nvim_win_is_valid(win) then pcall(vim.api.nvim_win_close, win, true) end
end

-- The question bar is our own float so the keymap can dismiss it from inside.
local prompt = { win = nil }

local function close_prompt()
  local win = prompt.win
  prompt.win = nil
  if win and vim.api.nvim_win_is_valid(win) then pcall(vim.api.nvim_win_close, win, true) end
  -- closing a float while typing leaves insert mode on in the code window, which
  -- would swallow the next keymap press
  pcall(vim.cmd, "stopinsert")
end

-- Esc/q in the sidebar dismisses the whole thing, including a question bar kept open
-- by live search
local function dismiss()
  close_sidebar()
  close_prompt()
end

local function sidebar_title(context)
  local key = M.config.keymap ~= "" and M.config.keymap or ":WhatThe"
  return string.format(" What the?! · %s · %s close ", context or "buffer", key)
end

local function sidebar_reusable()
  return state.win
    and vim.api.nvim_win_is_valid(state.win)
    and state.buf
    and vim.api.nvim_buf_is_valid(state.buf)
end

local function ensure_sidebar(context)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = "whatthe"
  vim.bo[buf].modifiable = false

  local width = math.max(30, math.min(48, math.floor(vim.o.columns * 0.28)))
  local win = vim.api.nvim_open_win(buf, false, { split = "right", win = 0, width = width })
  vim.wo[win].winfixwidth = true
  vim.wo[win].wrap = true
  vim.wo[win].number = false
  vim.wo[win].relativenumber = false
  vim.wo[win].signcolumn = "no"
  vim.wo[win].foldcolumn = "0"
  vim.wo[win].cursorline = true
  vim.wo[win].winbar = sidebar_title(context)

  local function result_starts()
    return vim.b[buf].whatthe_starts or {}
  end

  local function jump_to(n)
    local line = result_starts()[n]
    local w = vim.fn.bufwinid(buf)
    if line and w ~= -1 and vim.api.nvim_win_is_valid(w) then
      vim.api.nvim_win_set_cursor(w, { line, 0 })
    end
  end

  local function step(delta)
    local list = result_starts()
    local w = vim.fn.bufwinid(buf)
    if #list == 0 or w == -1 or not vim.api.nvim_win_is_valid(w) then return end
    local line = vim.api.nvim_win_get_cursor(w)[1]
    local idx = 1
    for i, l in ipairs(list) do
      if l <= line then idx = i end
    end
    idx = math.max(1, math.min(#list, idx + delta))
    vim.api.nvim_win_set_cursor(w, { list[idx], 0 })
  end

  for _, key in ipairs({ "j", "<Down>" }) do
    vim.keymap.set("n", key, function() step(1) end, { buffer = buf, silent = true, desc = "whatthe: next result" })
  end
  for _, key in ipairs({ "k", "<Up>" }) do
    vim.keymap.set("n", key, function() step(-1) end, { buffer = buf, silent = true, desc = "whatthe: previous result" })
  end
  for n = 1, 9 do
    vim.keymap.set("n", tostring(n), function() jump_to(n) end,
      { buffer = buf, silent = true, desc = "whatthe: jump to result " .. n })
  end

  vim.keymap.set("n", "<CR>", function()
    local src = (vim.b[buf].whatthe_sources or {})[vim.fn.line(".")] or ""
    local tag = src:match("(%S+)$")
    if tag and src ~= "context" and src ~= "fallback" then
      close_sidebar()
      vim.cmd("help " .. tag)
    end
  end, { buffer = buf, silent = true })

  vim.keymap.set("n", "q", dismiss, { buffer = buf, silent = true, desc = "whatthe: close" })
  vim.keymap.set("n", "<Esc>", dismiss, { buffer = buf, silent = true, desc = "whatthe: close" })
  
  state.win, state.buf = win, buf
  vim.api.nvim_create_autocmd("WinClosed", {
    group = state.augroup,
    callback = function(args)
      if state.win and tonumber(args.match) == state.win then state.win, state.buf = nil, nil end
    end,
  })
  return win, buf
end

local function set_lines(buf, lines)
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
end

-- questions submitted in this session; reopening the bar pre-fills the last one
local history = {}

local function remember(q)
  if q == "" or history[#history] == q then return end
  table.insert(history, q)
  if #history > 50 then table.remove(history, 1) end
end

local function ask(cb)
  if prompt.win and vim.api.nvim_win_is_valid(prompt.win) then close_prompt() end
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  -- a plain-English question is not code: switch off blink.cmp/LazyVim completion popups
  vim.b[buf].completion = false
  vim.b[buf].copilot_suggestion_auto_trigger = false
  vim.bo[buf].completefunc = ""
  vim.bo[buf].omnifunc = ""
  local width = math.max(40, math.min(80, math.floor(vim.o.columns * 0.45)))
  local win = vim.api.nvim_open_win(buf, true, {
    relative = "editor",
    style = "minimal",
    border = "rounded",
    row = math.max(0, math.floor(vim.o.lines * 0.22)),
    col = math.max(0, math.floor((vim.o.columns - width) / 2)),
    width = width,
    height = 1,
    title = " What the?! ",
    title_pos = "left",
  })
  prompt.win = win
  local text = function() return vim.trim(vim.api.nvim_buf_get_lines(buf, 0, 1, false)[1] or "") end
  local pos = #history + 1 -- #history + 1 is the unsent draft
  local draft = ""
  if #history > 0 then
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, { history[#history] })
    pos = #history
  end
  local timer
  local function stop() if timer then timer:stop() timer = nil end end
  local function show_line(q)
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, { q })
    vim.api.nvim_win_set_cursor(win, { 1, #q })
    stop()
    if q ~= "" then cb(q) end
  end
  local function history_step(delta)
    if #history == 0 then return end
    local cur = text()
    if delta < 0 then
      if pos > #history then
        draft = cur
        pos = #history
      elseif pos > 1 then
        pos = pos - 1
      else
        return
      end
      show_line(history[pos])
    else
      if pos < #history then
        pos = pos + 1
        show_line(history[pos])
      elseif pos == #history then
        pos = #history + 1
        show_line(draft)
      end
    end
  end
  local function submit()
    stop()
    local q = text()
    remember(q)
    close_prompt()
    cb(q)
  end
  local function cancel() stop() close_prompt() end
  local map = { buffer = buf, silent = true }
  vim.keymap.set({ "n", "i" }, "<CR>", submit, map)
  vim.keymap.set({ "n", "i" }, "<Up>", function() history_step(-1) end, map)
  vim.keymap.set({ "n", "i" }, "<Down>", function() history_step(1) end, map)
  vim.keymap.set("i", "<C-c>", cancel, map)
  vim.keymap.set({ "n", "i" }, "<Esc>", cancel, map)
  if M.config.keymap and M.config.keymap ~= "" then
    -- shortcut: the key doubles as prompt cancel, so typing its chars (" wt" with a
    -- space leader) dismisses the prompt; switch to a dedicated cancel key if that bites
    vim.keymap.set({ "n", "i" }, M.config.keymap, cancel, map)
  end
  -- answers arrive in ~20ms, so search while typing instead of after <CR>; the timer keeps
  -- it to one query per pause and is stopped by <CR>/<Esc> so a late answer cannot reopen
  vim.api.nvim_create_autocmd({ "TextChangedI", "TextChanged" }, {
    buffer = buf,
    callback = function()
      local q = text()
      -- typing starts a new draft instead of editing the history entry
      if q ~= (pos <= #history and history[pos] or draft) then
        pos = #history + 1
        draft = q
      end
      stop()
      timer = vim.defer_fn(function()
        timer = nil
        local q2 = text()
        if q2 ~= "" then cb(q2) end
      end, 120)
    end,
  })
  vim.cmd(#history > 0 and "startinsert!" or "startinsert")
end

function M.open()
  if prompt.win and vim.api.nvim_win_is_valid(prompt.win) then
    close_prompt()
    return
  end
  if sidebar_reusable() then
    -- one press closes the sidebar, it stays closed; 2<keymap> closes and re-asks
    local reopen = (vim.v.count or 0) >= 2
    close_sidebar()
    if not reopen then return end
  end
  local ctx = current_context()
  local buf, asked = nil, 0
  local function show(q)
    if q == "" then return end
    if not (buf and vim.api.nvim_buf_is_valid(buf)) then
      _, buf = ensure_sidebar(ctx)
      set_lines(buf, { "  Searching..." })
    end
    asked = asked + 1
    local mine = asked
    run_query(q, ctx, function(results, err)
      -- a slower earlier query must not overwrite the answer to what was typed since
      if not (buf and vim.api.nvim_buf_is_valid(buf)) or mine ~= asked then return end
      if err then
        set_lines(buf, { "  Error: " .. err })
        return
      end
      render_results(buf, results)
    end)
  end
  ask(show)
end

function M.setup(opts)
  -- setup runs twice (plugin/ then the user's config): drop the previous keymap first
  if M._mapped then pcall(vim.keymap.del, "n", M._mapped) end
  M._mapped = nil
  M.config = vim.tbl_deep_extend("force", M.config, opts or {})
  vim.api.nvim_create_user_command("WhatThe", function() M.open() end, {
    desc = "Ask a natural language nvim question",
  })
  if M.config.keymap and M.config.keymap ~= "" then
    vim.keymap.set("n", M.config.keymap, function() M.open() end, { desc = "WhatThe: ask nvim question", silent = true })
    M._mapped = M.config.keymap
  end
end

return M
