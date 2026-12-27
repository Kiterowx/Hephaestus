local moon = require("moonscript.base")
local function compile(source, target)
    local input = assert(io.open(source, "rb"))
    local text = assert(input:read("*a"))
    input:close()
    local lua, message = moon.to_lua(text)
    assert(lua, source .. " " .. tostring(message))
    assert(loadstring(lua, "@" .. source))
    local output = assert(io.open(target, "wb"))
    assert(output:write(lua, "\n"))
    assert(output:close())
end

for _, path in ipairs(arg) do
    assert(path:match("%.moon$"), "Expected MoonScript files.")
    compile(path, (path:gsub("%.moon$", ".lua")))
end
