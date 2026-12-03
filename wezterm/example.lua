-- A minimal WezTerm config that only adds the iTerm2-style copy mode.
--
-- Put iterm2_copy_mode.lua next to your own wezterm.lua and call apply() at
-- the end, after config.colors and config.keys are set.

local wezterm = require 'wezterm'
local config = wezterm.config_builder()

require('iterm2_copy_mode').apply(config)

return config
