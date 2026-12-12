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

local function run_query(query, cb)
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

function M.open()
  -- results buffer/window
  local rbuf = vim.api.nvim_create_buf(false, true)
  vim.bo[rbuf].buftype = "nofile"
  vim.bo[rbuf].bufhidden = "wipe"
  vim.bo[rbuf].swapfile = false
  vim.bo[rbuf].filetype = "whatthe"
  vim.bo[rbuf].modifiable = false

  local width = math.floor(vim.o.columns * 0.6)
  local height = math.floor(vim.o.lines * 0.5)
  if width < 50 then width = math.min(50, vim.o.columns - 4) end
  if height < 10 then height = math.min(10, vim.o.lines - 4) end
  local row = math.floor((vim.o.lines - height) / 2) - 2
  local col = math.floor((vim.o.columns - width) / 2)
  if row < 0 then row = 0 end
  if col < 0 then col = 0 end

  local rwin = vim.api.nvim_open_win(rbuf, false, {
    relative = "editor",
    width = width,
    height = height,
    row = row,
    col = col,
    style = "minimal",
    border = "rounded",
    title = " whatthe.nvim ",
    title_pos = "center",
  })
  vim.wo[rwin].wrap = true
  vim.wo[rwin].cursorline = true

  -- prompt buffer/window (1 line, below-ish top? we'll put it above results)
  local pbuf = vim.api.nvim_create_buf(false, true)
  vim.bo[pbuf].buftype = "prompt"
  vim.bo[pbuf].bufhidden = "wipe"
  vim.bo[pbuf].swapfile = false

  local pwin = vim.api.nvim_open_win(pbuf, true, {
    relative = "editor",
    width = width,
    height = 1,
    row = row + height + 1,
    col = col,
    style = "minimal",
    border = "rounded",
    title = " Ask (Enter to search, q/Esc to close) ",
    title_pos = "center",
  })

  local function close()
    if vim.api.nvim_win_is_valid(pwin) then vim.api.nvim_win_close(pwin, true) end
    if vim.api.nvim_win_is_valid(rwin) then vim.api.nvim_win_close(rwin, true) end
  end

  -- initial message
  vim.bo[rbuf].modifiable = true
  vim.api.nvim_buf_set_lines(rbuf, 0, -1, false, {
    "  Type a question below and press Enter.",
    "  Examples: \"how do I quit\", \"search and replace\", \"split window\"",
    "",
    "  Results show commands to type/memorize (nothing is executed).",
  })
  vim.bo[rbuf].modifiable = false

  vim.fn.prompt_setprompt(pbuf, "> ")
  vim.fn.prompt_setcallback(pbuf, function(text)
    local q = vim.trim(text or "")
    if q == "" then return end
    vim.bo[rbuf].modifiable = true
    vim.api.nvim_buf_set_lines(rbuf, 0, -1, false, { "  Searching..." })
    vim.bo[rbuf].modifiable = false
    run_query(q, function(results, err)
      if not vim.api.nvim_buf_is_valid(rbuf) then return end
      if err then
        vim.bo[rbuf].modifiable = true
        vim.api.nvim_buf_set_lines(rbuf, 0, -1, false, { "  Error: " .. err })
        vim.bo[rbuf].modifiable = false
        return
      end
      render_results(rbuf, results, q)
    end)
  end)

  -- close keymaps
  for _, buf in ipairs({ pbuf, rbuf }) do
    vim.keymap.set("n", "q", close, { buffer = buf, nowait = true, silent = true })
    vim.keymap.set("n", "<Esc>", close, { buffer = buf, nowait = true, silent = true })
  end
  vim.keymap.set("i", "<C-c>", close, { buffer = pbuf, nowait = true, silent = true })

  -- when prompt window closes, close results too
  vim.api.nvim_create_autocmd("WinClosed", {
    buffer = pbuf,
    once = true,
    callback = function()
      vim.schedule(function()
        if vim.api.nvim_win_is_valid(rwin) then pcall(vim.api.nvim_win_close, rwin, true) end
      end)
    end,
  })

  vim.cmd("startinsert")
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
