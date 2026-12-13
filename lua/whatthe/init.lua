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

local function run_query(query, context, cb)
  local bin = find_bin()
  if vim.fn.executable(bin) ~= 1 then
    cb(nil, "whatthe binary not found. Build it: cd " .. plugin_root() .. "/backend && cargo build --release")
    return
  end
  local cmd = { bin, "--limit", tostring(M.config.limit) }
  if M.config.db and M.config.db ~= "" then
    table.insert(cmd, "--db")
    table.insert(cmd, M.config.db)
  end
  local docdir = M.config.docdir
  if (not docdir or docdir == "") then
    local rt = vim.env["VIMRUNTIME"]
    if rt and rt ~= "" then docdir = rt .. "/doc" end
  end
  if docdir and docdir ~= "" then
    table.insert(cmd, "--docdir")
    table.insert(cmd, docdir)
  end
  table.insert(cmd, "--context")
  table.insert(cmd, context)
  table.insert(cmd, query)
  vim.system(cmd, { text = true }, function(obj)
    vim.schedule(function()
      if obj.code ~= 0 then
        cb(nil, (obj.stderr ~= "" and obj.stderr) or ("whatthe exited " .. obj.code))
        return
      end
      local ok, decoded = pcall(vim.json.decode, obj.stdout)
      if not ok or type(decoded) ~= "table" then
        cb(nil, "bad response from whatthe: " .. tostring(obj.stdout))
        return
      end
      if not decoded.ok then
        cb(nil, decoded.error or "unknown error")
        return
      end
      cb(decoded.results or {}, nil)
    end)
  end)
end

local function render_results(buf, results, query)
  local lines = {}
  local highlights = {} -- {line, col_start, col_end, hl}
  local function add(text, hl)
    -- nvim_buf_set_lines rejects items containing newlines
    for part in tostring(text):gmatch("[^\n]+") do
      table.insert(lines, part)
      if hl then table.insert(highlights, { #lines - 1, 0, -1, hl }) end
    end
  end

  if #results == 0 then
    add("  No matches. Try different words (e.g. \"quit\", \"split\", \"search replace\").", "Comment")
  else
    for i, r in ipairs(results) do
      local cmds = table.concat(r.commands or {}, "  ")
      add(string.format(" %d. %s", i, r.question or ""), "Title")
      local ans = (r.answer or ""):gsub("%s+", " "):gsub("^%s+", ""):gsub("%s+$", "")
      add("    " .. ans, "Normal")
      add("    " .. cmds, "Special")
      if i < #results then add("") end
    end
  end
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  local ns = vim.api.nvim_create_namespace("whatthe")
  vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
  for _, h in ipairs(highlights) do
    pcall(vim.api.nvim_buf_add_highlight, buf, ns, h[4], h[1], h[2], h[3])
  end
end

-- Results live in one reusable right-hand sidebar: code stays visible and focused.
local state = { win = nil, buf = nil, context = nil }

local function close_sidebar()
  local win = state.win
  state.win, state.buf, state.context = nil, nil, nil
  if win and vim.api.nvim_win_is_valid(win) then pcall(vim.api.nvim_win_close, win, true) end
end

local function sidebar_title(context)
  return string.format(" whatthe · %s · q close ", context or "buffer")
end

local function sidebar_reusable()
  return state.win
    and vim.api.nvim_win_is_valid(state.win)
    and state.buf
    and vim.api.nvim_buf_is_valid(state.buf)
end

local function ensure_sidebar(context)
  if sidebar_reusable() then
    vim.wo[state.win].winbar = sidebar_title(context)
    state.context = context
    -- no code to keep focused on the dashboard, and its q mapping would quit nvim
    if context == "dashboard" then vim.api.nvim_set_current_win(state.win) end
    return state.win, state.buf
  end
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = "nofile"
  vim.bo[buf].bufhidden = "wipe"
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = "whatthe"
  vim.bo[buf].modifiable = false

  local width = math.max(30, math.min(48, math.floor(vim.o.columns * 0.28)))
  -- enter=false keeps focus in the code window; the dashboard has no code and
  -- its q mapping quits nvim, so focus the sidebar there
  local win = vim.api.nvim_open_win(buf, context == "dashboard", { split = "right", win = 0, width = width })
  vim.wo[win].winfixwidth = true
  vim.wo[win].wrap = true
  vim.wo[win].number = false
  vim.wo[win].relativenumber = false
  vim.wo[win].signcolumn = "no"
  vim.wo[win].foldcolumn = "0"
  vim.wo[win].winbar = sidebar_title(context)
  vim.keymap.set("n", "q", close_sidebar, { buffer = buf, nowait = true, silent = true })
  vim.keymap.set("n", "<Esc>", close_sidebar, { buffer = buf, nowait = true, silent = true })
  state.win, state.buf, state.context = win, buf, context
  vim.api.nvim_create_autocmd("WinClosed", {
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

function M.open()
  vim.ui.input({ prompt = "whatthe: " }, function(input)
    local q = vim.trim(input or "")
    if q == "" then return end
    local ctx = current_context()
    -- asking from the sidebar itself keeps the context it was opened from
    if state.buf and state.context and vim.api.nvim_get_current_buf() == state.buf then
      ctx = state.context
    end
    local _, buf = ensure_sidebar(ctx)
    set_lines(buf, { "  Searching..." })
    run_query(q, ctx, function(results, err)
      if not vim.api.nvim_buf_is_valid(buf) then return end
      if err then
        set_lines(buf, { "  Error: " .. err })
        return
      end
      render_results(buf, results, q)
    end)
  end)
end

function M.setup(opts)
  M.config = vim.tbl_deep_extend("force", M.config, opts or {})
  vim.api.nvim_create_user_command("WhatThe", function() M.open() end, {
    desc = "Ask a natural language nvim question",
  })
  if M.config.keymap and M.config.keymap ~= "" then
    vim.keymap.set("n", M.config.keymap, function() M.open() end, { desc = "WhatThe: ask nvim question", silent = true })
  end
end

return M
