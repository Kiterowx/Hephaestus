local json = require("l0.dkjson")
local Config = {}
Config.__index = Config

function Config:getView(file, sections, defaults)
    return setmetatable({file=file, key=sections[1], c=defaults}, Config)
end

local function readConfig(file)
    local ioBridge = require("kite.PyBridge")
    if not ioBridge.fileExists(file) then return {} end
    local text = assert(ioBridge.readFile(file))
    local data, _, err = json.decode(text:gsub("^\239\187\191", ""), 1, nil)
    assert(type(data) == "table", err or "Invalid Hephaestus settings.")
    return data
end

function Config:load()
    local values = readConfig(self.file)[self.key]
    if values == nil then return false end
    assert(type(values) == "table", "Invalid settings for " .. self.key)
    self.c = values
    return true
end

function Config:write()
    local ioBridge = require("kite.PyBridge")
    local data = readConfig(self.file)
    data[self.key] = self.c
    assert(ioBridge.ensureDir(ioBridge.parentPath(self.file)))
    return ioBridge.writeFile(self.file, json.encode(data, {indent=true}) .. "\n")
end

local Local = {ConfigHandler=Config, UnitTestSuite={UnitTest=require("l0.DependencyControl.utils")}}
local Record = {}
Record.__index = Record
local pending = {}

function Record:requireModules()
    local dependencies, values = self[1] or {}, {}
    for index, spec in ipairs(dependencies) do
        local name = type(spec) == "table" and spec[1] or spec
        if pending[name] then
            values[index] = pending[name]
        elseif type(spec) == "table" and spec.optional then
            local ok, value = pcall(require, name)
            if ok then values[index] = value end
        else
            values[index] = require(name)
        end
    end
    return unpack(values, 1, #dependencies)
end

function Record:register(value)
    local ref = pending[self.moduleName]
    if ref then
        pending[self.moduleName] = nil
        setmetatable(ref, {
            __index=value,
            __newindex=value,
            __call=function(_, ...) return value(...) end
        })
    end
    return value
end

function Record:checkOptionalModules(name)
    local ok, detail = pcall(require, name)
    if ok then return true end
    return false, tostring(detail)
end

local function parts(version)
    if type(version) == "number" then
        return math.floor(version / 65536) % 256, math.floor(version / 256) % 256, version % 256
    end
    local a, b, c = tostring(version):match("^(%d+)%.(%d+)%.(%d+)")
    return tonumber(a), tonumber(b), tonumber(c)
end

function Record:checkVersion(other, level)
    local a, b, c = parts(self.version)
    local x, y, z = parts(other.version)
    return a and x and (a > x or a == x and (level == "major" or b > y
        or b == y and (level == "minor" or c >= z)))
end

function Record:getVersionString()
    return ("%d.%d.%d"):format(parts(self.version))
end

local Logger = {}
function Logger:error(message, ...)
    error(tostring(message):format(...), 2)
end
function Logger:assert(test, message, ...)
    if not test then self:error(message or "Assertion failed.", ...) end
    return test
end
function Logger:trace() end
function Logger:dumpToString(value)
    local ok, result = pcall(json.encode, value)
    return ok and result or tostring(value)
end
function Record:getLogger() return Logger end

return setmetatable(Local, {__call=function(_, record)
    if record.moduleName and not record.virtual then pending[record.moduleName] = {} end
    return setmetatable(record, Record)
end})
