-- whatthe.nvim: natural-language nvim command lookup.
-- Loads with defaults. Users can call require("whatthe").setup({...}) to override.
if vim.g.loaded_whatthe then return end
vim.g.loaded_whatthe = true

require("whatthe").setup()
