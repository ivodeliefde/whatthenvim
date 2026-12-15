-- :checkhealth whatthe
local M = {}

local health = vim.health

local function check_nvim()
  if vim.fn.has("nvim-0.10") == 1 then
    local v = vim.version()
    health.ok(string.format("Neovim %d.%d.%d", v.major, v.minor, v.patch))
    return true
  end
  health.error("Neovim 0.10 or newer is required (whatthe uses vim.system)")
  return false
end

local function check_bin(h, config)
  local bin = h.find_bin()
  if vim.fn.executable(bin) ~= 1 then
    local advice = {
      "Run `bash scripts/install.sh` in " .. h.plugin_root(),
      "or build it: `cargo build --release --locked --manifest-path backend/Cargo.toml`",
    }
    if config.bin and config.bin ~= "" then
      table.insert(advice, 1, "Check the `bin` option passed to setup(): " .. config.bin)
    end
    health.error("whatthe binary not found: " .. bin, advice)
    return nil
  end
  health.ok("Backend binary: " .. vim.fn.exepath(bin))
  return bin
end

local function check_docdir(h)
  local dir = h.docdir()
  if not dir then
    health.warn("No doc directory configured and $VIMRUNTIME is unset", {
      "The backend will ask `nvim` for its runtime docs; set `docdir` in setup() if that fails",
    })
  elseif vim.fn.filereadable(dir .. "/usr_01.txt") == 1 then
    health.ok("Neovim docs: " .. dir)
  else
    health.warn("No usr_01.txt in " .. dir .. "; answers fall back to a small built-in list", {
      "Point `docdir` in setup() at Neovim's runtime `doc` directory",
    })
  end
end

local function check_db(h)
  local path = h.db_path()
  -- the backend creates missing directories, so the nearest existing one must be writable
  local parent = vim.fn.fnamemodify(path, ":h")
  while vim.fn.isdirectory(parent) == 0 and vim.fn.fnamemodify(parent, ":h") ~= parent do
    parent = vim.fn.fnamemodify(parent, ":h")
  end
  if vim.fn.filereadable(path) == 1 then
    if vim.fn.filewritable(path) == 1 then
      health.ok("Database: " .. path)
    else
      health.error("Database is not writable: " .. path, { "Fix its permissions, or delete it so it is rebuilt" })
    end
  elseif vim.fn.filewritable(parent) == 2 then
    health.info("Database not created yet; the first question builds it at " .. path)
  else
    health.error("Cannot create the database: " .. parent .. " is not writable", {
      "Set `db` in setup() to a writable path",
    })
  end
end

local function check_query(h, bin)
  -- the first query also builds the index, which takes a few seconds
  local obj = vim.system(h.query_cmd(bin, "split window", "general"), { text = true }):wait(60000)
  if obj.signal and obj.signal ~= 0 then
    health.error("Test query timed out or was killed (signal " .. obj.signal .. ")")
    return
  end
  local results, err = h.decode_response(obj)
  if err then
    health.error("Test query failed: " .. vim.trim(err))
    return
  end
  if #results == 0 then
    health.warn("Test query \"split window\" returned no results", {
      "Delete the database so it is rebuilt: " .. h.db_path(),
    })
    return
  end
  local from_docs = false
  for _, r in ipairs(results) do
    if r.source and r.source ~= "" and r.source ~= "fallback" then from_docs = true end
  end
  if from_docs then
    health.ok(string.format("Test query \"split window\" returned %d results from the docs", #results))
  else
    health.warn("Answers come from the built-in fallback list, not from Neovim's docs", {
      "Check the doc directory above, then delete the database so it is rebuilt: " .. h.db_path(),
    })
  end
end

local function check_keymap(config)
  local key = config.keymap
  if not key or key == "" then
    health.info("No keymap configured; use :WhatThe")
    return
  end
  local map = vim.fn.maparg(key, "n", false, true)
  if type(map) == "table" and (map.desc or ""):find("WhatThe", 1, true) then
    health.ok("Keymap: " .. key)
  elseif type(map) == "table" and map.lhs then
    health.warn("Keymap " .. key .. " is mapped to something else", {
      "Pick another `keymap` in setup(), or remove the other mapping",
    })
  else
    health.warn("Keymap " .. key .. " is not mapped", { "Call require(\"whatthe\").setup()" })
  end
end

function M.check()
  health.start("whatthe")
  local whatthe = require("whatthe")
  local h = whatthe._health
  if not check_nvim() then return end
  local bin = check_bin(h, whatthe.config)
  check_docdir(h)
  if bin then check_query(h, bin) end
  check_db(h)
  check_keymap(whatthe.config)
end

return M
