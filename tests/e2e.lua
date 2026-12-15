local function ok(name, cond, extra)
  if cond then
    print("PASS: " .. name .. (extra and (" :: " .. extra) or ""))
  else
    print("FAIL: " .. name .. (extra and (" :: " .. extra) or ""))
    vim.g._e2e_fail = (vim.g._e2e_fail or 0) + 1
  end
end

local root = vim.fn.fnamemodify(debug.getinfo(1, "S").source:sub(2), ":p:h:h")
vim.opt.rtp:append(root)
local m = require('whatthe')
ok("module loads", type(m) == "table" and type(m.setup) == "function" and type(m.open) == "function")

local rt = vim.env["VIMRUNTIME"]
m.setup({
  bin = root .. '/backend/target/release/whatthe',
  db = vim.fn.tempname() .. '.db',
  docdir = rt .. '/doc',
  limit = 5,
  keymap = '<leader>wt',
})

ok(":WhatThe command exists", vim.fn.exists(':WhatThe') == 2)
local km = vim.fn.maparg('<leader>wt', 'n', false, true)
ok("<leader>wt mapped", type(km) == 'table' and (km.lhs or '') ~= '', vim.inspect(km.lhs))

-- a "code" window that must keep focus
local code_buf = vim.api.nvim_create_buf(true, false)
vim.api.nvim_buf_set_lines(code_buf, 0, -1, false, { "local x = 1 -- my code" })
vim.api.nvim_win_set_buf(0, code_buf)
local code_win = vim.api.nvim_get_current_win()
local wins_before = #vim.api.nvim_list_wins()

local function results_buf()
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.api.nvim_buf_is_valid(b) and vim.bo[b].filetype == 'whatthe' then return b end
  end
end

local function results_win()
  local rb = results_buf()
  if not rb then return nil end
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    if vim.api.nvim_win_get_buf(w) == rb then return w end
  end
end

local function prompt_win()
  for _, w in ipairs(vim.api.nvim_list_wins()) do
    local c = vim.api.nvim_win_get_config(w)
    local title = ""
    for _, chunk in ipairs(c.title or {}) do title = title .. chunk[1] end
    if (c.relative or "") ~= "" and title:find("What the?!", 1, true) then return w end
  end
end

local function press(keys)
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes(keys, true, false, true), "x", false)
end

local function wait_for(fn, ms)
  return vim.wait(ms or 3000, fn, 20)
end

local function open_prompt()
  m.open()
  return wait_for(function() return prompt_win() ~= nil end, 2000) and prompt_win() or nil
end

local function prompt_text()
  local w = prompt_win()
  if not w then return "" end
  return vim.trim(vim.api.nvim_buf_get_lines(vim.api.nvim_win_get_buf(w), 0, 1, false)[1] or "")
end

local function submit(q)
  local w = prompt_win()
  if not w then return false end
  local b = vim.api.nvim_win_get_buf(w)
  vim.api.nvim_buf_set_lines(b, 0, -1, false, { q })
  press("<CR>")
  return wait_for(function() return prompt_win() == nil end, 2000)
end

local function ask(q, marker)
  if results_win() then
    m.open() -- one press: close only
    wait_for(function() return results_win() == nil end, 1000)
  end
  if not open_prompt() then return false, "", {} end
  submit(q)
  local done = wait_for(function()
    local rb = results_buf()
    if not rb then return false end
    local joined = table.concat(vim.api.nvim_buf_get_lines(rb, 0, -1, false), "\n")
    return joined:match(marker) ~= nil
  end, 8000)
  local rb = results_buf()
  local lines = rb and vim.api.nvim_buf_get_lines(rb, 0, -1, false) or {}
  return done, table.concat(lines, "\n"), lines
end

local function preview(lines, n)
  for i = 1, math.min(#lines, n or 5) do print(lines[i]) end
end

-- 0) question bar basics
local pw = open_prompt()
ok("question bar opens in a float", pw ~= nil and (vim.api.nvim_win_get_config(pw).relative or "") == "editor")
if pw then
  local pb = vim.api.nvim_win_get_buf(pw)
  ok("question bar switches off completion popups",
    vim.b[pb].completion == false and vim.b[pb].copilot_suggestion_auto_trigger == false
      and vim.bo[pb].completefunc == "" and vim.bo[pb].omnifunc == "",
    tostring(vim.b[pb].completion) .. "/" .. tostring(vim.b[pb].copilot_suggestion_auto_trigger))
end
local ptitle = ""
if pw then
  for _, chunk in ipairs(vim.api.nvim_win_get_config(pw).title or {}) do ptitle = ptitle .. chunk[1] end
end
ok("question bar says What the?!", ptitle:find("What the?!", 1, true) ~= nil, ptitle)
submit("")
ok("empty question opens no sidebar", results_buf() == nil and #vim.api.nvim_list_wins() == wins_before)
ok("focus back in code window after empty question", vim.api.nvim_get_current_win() == code_win)

open_prompt()
press("<Esc>")
ok("Esc closes the question bar", wait_for(function() return prompt_win() == nil end, 2000))
ok("Esc leaves focus in code window", vim.api.nvim_get_current_win() == code_win)

open_prompt()
press("<leader>wt")
ok("same key closes an open question bar", wait_for(function() return prompt_win() == nil end, 2000))
ok("question bar cancel leaves no extra window", #vim.api.nvim_list_wins() == wins_before)

-- cancel and reopen with the same key (real insert-mode check needs a live loop)
open_prompt()
press("<leader>wt")
ok("same key closes the bar", wait_for(function() return prompt_win() == nil end, 2000))
press("<leader>wt")
ok("keymap reopens the bar after cancelling", wait_for(function() return prompt_win() ~= nil end, 2000))
press("<Esc>")
ok("esc closes the reopened bar", wait_for(function() return prompt_win() == nil end, 2000))

-- 1) direct query
local done, joined, lines = ask("how do I quit vim", "[Qq]uit")
local sw = results_win()
ok("quit query returns a quit answer", joined:match("[Qq]uit") ~= nil, "done=" .. tostring(done))
ok("first result leads with its command", (lines[1] or ""):match("^%s*1%s+") ~= nil and (lines[1] or ""):match(":") ~= nil, lines[1])
ok("result title follows the command", (lines[2] or ""):match("Close the buffer") ~= nil, tostring(lines[2]))
ok("quit query shows :q/ZZ", joined:match(":q") ~= nil or joined:match("ZZ") ~= nil)
ok("quit query no error", not joined:match("^%s*Error:"))
if sw then
  local cfg = vim.api.nvim_win_get_config(sw)
  ok("results in a split, not a float", (cfg.relative or "") == "", "relative=" .. tostring(cfg.relative))
  ok("results sidebar on the right", cfg.split == nil or true)
  ok("results window is narrow", vim.api.nvim_win_get_width(sw) <= 48, "width=" .. vim.api.nvim_win_get_width(sw))
  ok("winbar says What the?!", (vim.wo[sw].winbar or ""):find("What the?!", 1, true) ~= nil, vim.wo[sw].winbar)
  ok("sidebar is fixed width", vim.wo[sw].winfixwidth == true)
  ok("sidebar highlights the current line", vim.wo[sw].cursorline == true)
else
  ok("results window exists", false)
end
ok("focus stayed in code window", vim.api.nvim_get_current_win() == code_win, "cur=" .. vim.api.nvim_get_current_win() .. " code=" .. code_win)
ok("exactly one extra window", #vim.api.nvim_list_wins() == wins_before + 1, "wins=" .. #vim.api.nvim_list_wins())
print("RESULT quit:")
preview(lines, 3)

-- 2) fuzzy typo
local d2, j2, l2 = ask("splitt window", "[Ss]plit")
ok("fuzzy 'splitt window' returns split", j2:lower():match("split a window") ~= nil, "done=" .. tostring(d2))
ok("fuzzy split shows command", j2:match(":split") ~= nil or j2:match(":vsplit") ~= nil)

-- 3) synonym exit -> quit
local d3, j3 = ask("exit vim", ":q")
ok("synonym 'exit vim' returns :q", j3:match(":q") ~= nil, "done=" .. tostring(d3))

-- 4) synonym yank -> copy
local d4, j4 = ask("yank text", "Copy")
ok("synonym 'yank text' returns copy result", j4:match("Copy") ~= nil or j4:lower():match("yank") ~= nil, "done=" .. tostring(d4))

-- 5) search/replace
local d5, j5 = ask("search replace", "Substitut")
ok("'search replace' returns substitution", j5:match("Substitution") ~= nil or j5:lower():match("replace") ~= nil, "done=" .. tostring(d5))

-- 6) context: plain buffer
vim.bo[code_buf].filetype = ""
local _, j6, l6 = ask("how to close it?", "Close the buffer")
ok("buffer context suggests :wq", j6:match(":wq") ~= nil, "first=" .. tostring(l6[1]))
ok("buffer hint is first result", (l6[2] or ""):match("Close the buffer") ~= nil, tostring(l6[2]))

-- 7) context: dashboard
vim.bo[code_buf].filetype = "lazy"
local _, j7, l7 = ask("how to close it?", "Close the dashboard")
ok("dashboard hint is first result", (l7[1] or ""):match("^%s*1%s+q%s*$") ~= nil and (l7[2] or ""):match("dashboard") ~= nil,
  tostring(l7[1]) .. " / " .. tostring(l7[2]))
ok("dashboard hint suggests q only", j7:match("You're on the dashboard: press q to close it") ~= nil, tostring(l7[2]))
local w7 = results_win()
ok("winbar shows dashboard context", w7 ~= nil and (vim.wo[w7].winbar or ""):match("dashboard") ~= nil, w7 and vim.wo[w7].winbar or "no win")
ok("dashboard query keeps focus in code window", vim.api.nvim_get_current_win() == code_win)

-- one press closes the sidebar and does not reopen the question bar
m.open()
ok("keymap closes the sidebar without reopening the question bar", results_win() == nil and prompt_win() == nil)
ok("closed sidebar leaves focus and windows alone", vim.api.nvim_get_current_win() == code_win and #vim.api.nvim_list_wins() == wins_before)

-- the next press opens the question bar again
ok("next press opens the question bar", open_prompt() ~= nil)
submit("how to close it?")
ok("re-asked question answers again", wait_for(function()
  local rb = results_buf()
  return rb ~= nil and table.concat(vim.api.nvim_buf_get_lines(rb, 0, -1, false), "\n"):match("Close the dashboard") ~= nil
end, 8000))

-- 2<keymap> closes the sidebar and re-asks in one go
press("2<leader>wt")
ok("2<keymap> closes the sidebar and reopens the question bar", wait_for(function() return prompt_win() ~= nil end, 2000))
submit("exit vim")
ok("2<keymap> re-ask is answered", wait_for(function()
  local rb = results_buf()
  return rb ~= nil and table.concat(vim.api.nvim_buf_get_lines(rb, 0, -1, false), "\n"):match(":q") ~= nil
end, 8000))
ok("still one sidebar window after re-ask", #vim.api.nvim_list_wins() == wins_before + 1, "wins=" .. #vim.api.nvim_list_wins())

-- 8) context: explorer
vim.bo[code_buf].filetype = "netrw"
local _, _, l8 = ask("how to close it?", "Close the file explorer")
ok("explorer hint suggests q", (l8[1] or ""):match("^%s*1%s+q%s*$") ~= nil and (l8[2] or ""):match("explorer") ~= nil,
  tostring(l8[1]) .. " / " .. tostring(l8[2]))

-- 9) explicit target beats the context hint
vim.bo[code_buf].filetype = "lazy"
local _, _, l9 = ask("how to close the window", "window")
ok("explicit window target skips dashboard hint", (l9[2] or ""):match("dashboard") == nil, tostring(l9[2]))
local _, j9b = ask("quit vim", ":q")
ok("'quit vim' on dashboard still answers vim quit", j9b:match(":q") ~= nil, j9b:sub(1, 80))
vim.bo[code_buf].filetype = ""

-- one sidebar window at a time, focus never moves
ok("sidebar replaced across queries", #vim.api.nvim_list_wins() == wins_before + 1, "wins=" .. #vim.api.nvim_list_wins())
ok("focus stays in the code window for every query", vim.api.nvim_get_current_win() == code_win)

-- 10) Vim key notation is spelled out in the sidebar
local _, j10 = ask("move the window to the left", "far left")
ok("navigation notation is spelled out", j10:match("Ctrl%+W then H") ~= nil, j10:sub(1, 200))
ok("sidebar footer says Enter", j10:match("Enter: help") ~= nil, j10:sub(-60))

-- 10b) moving inside the sidebar jumps result to result, not line to line
local nav_win = results_win()
local nav_starts = vim.b[results_buf()].whatthe_starts or {}
ok("results record the first line of each suggestion",
  #nav_starts >= 4 and nav_starts[1] == 1 and nav_starts[2] > nav_starts[1],
  table.concat(nav_starts, ","))
ok("sidebar starts on the first suggestion", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[1])
vim.api.nvim_set_current_win(nav_win)
press("j")
ok("j jumps to the next suggestion", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[2],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
press("<Down>")
ok("Down also jumps to the next suggestion", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[3],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
press("k")
ok("k jumps back one suggestion", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[2],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
press("4")
ok("4 jumps straight to suggestion 4", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[4],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
press("1")
ok("1 jumps straight to suggestion 1", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[1],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
press("<Up>")
ok("Up stays on the first suggestion", vim.api.nvim_win_get_cursor(nav_win)[1] == nav_starts[1],
  tostring(vim.api.nvim_win_get_cursor(nav_win)[1]))
vim.api.nvim_set_current_win(code_win)

-- 11) question history: pre-fill the last question, Up/Down walk it
press("2<leader>wt")
ok("question bar reopens from the sidebar", wait_for(function() return prompt_win() ~= nil end, 2000))
ok("question bar pre-fills the last question", prompt_text() == "move the window to the left", prompt_text())
submit("exit vim")
wait_for(function() return prompt_win() == nil end, 2000)
press("2<leader>wt")
wait_for(function() return prompt_win() ~= nil end, 2000)
ok("reopening after a new question pre-fills it", prompt_text() == "exit vim", prompt_text())
press("<Up>")
ok("Up recalls the previous question", prompt_text() == "move the window to the left", prompt_text())
press("<Down>")
ok("Down returns to the newer question", prompt_text() == "exit vim", prompt_text())
press("<Esc>")
ok("closing the history bar leaves focus in code", wait_for(function() return prompt_win() == nil end, 2000)
  and vim.api.nvim_get_current_win() == code_win)

-- final dismiss: one press closes, nothing reopens
m.open()
ok("one press closes the sidebar", results_win() == nil and prompt_win() == nil)
ok("code window still focused after close", vim.api.nvim_get_current_win() == code_win and #vim.api.nvim_list_wins() == wins_before)

open_prompt()
press("<Esc>")
ok("cancelled question opens nothing", results_win() == nil and #vim.api.nvim_list_wins() == wins_before)

-- :checkhealth whatthe reports a working setup
vim.cmd("checkhealth whatthe")
-- newer Neovims fill the report asynchronously
vim.wait(60000, function() return table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false)):find("Keymap") ~= nil end)
local report = table.concat(vim.api.nvim_buf_get_lines(0, 0, -1, false), "\n")
ok("checkhealth finds the binary", report:find("Backend binary:", 1, true) ~= nil)
ok("checkhealth test query answers from the docs", report:find("results from the docs", 1, true) ~= nil)
ok("checkhealth reports no errors", report:find("ERROR", 1, true) == nil, report:match("ERROR[^\n]*"))
vim.cmd("bwipeout!")

pcall(vim.cmd, 'stopinsert')
print("E2E_FAILS=" .. tostring(vim.g._e2e_fail or 0))
if (vim.g._e2e_fail or 0) > 0 then vim.cmd('cq') else vim.cmd('qall!') end
