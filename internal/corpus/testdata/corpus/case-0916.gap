The Lua requires of config.lazy, config.options and config.assigned all
resolve to external:import targets although lua/config/lazy.lua, options.lua
and assigned.lua exist in the fixture. They should resolve to IMPORTS
file:lua/config/<name>.lua.

check: shows IMPORTS file:init.lua -> external:import:config.lazy
check: lacks IMPORTS file:init.lua -> file:lua/config/lazy.lua
