script_name = "Hephaestus"
script_description = "Drawing, Mask, Motion, Warp, Audio, Blur and Muxing for Aegisub."
script_author = "Kiterow"
script_version = "2.4.0"
script_namespace = "kite.Hephaestus"

local function start()
    local script = debug.getinfo(1, "S").source:gsub("^@", ""):gsub("\\", "/")
    local profile = script:match("^(.*)/automation/autoload/[^/]+$")
    assert(profile and #profile > 0, "Place kite.Hephaestus.lua in automation/autoload beside the Hephaestus folder.")
    local function read(file)
        local handle = io.open(file, "rb")
        if not handle then return nil end
        local data = handle:read(65537)
        handle:close()
        assert(data and #data <= 65536, "Invalid Hephaestus file: " .. file)
        return data
    end
    local home = profile .. "/Hephaestus"
    local state = read(home .. "/native.json")
    if not state then
        local location = read(home .. "/location.txt")
        if location then
            home = location:gsub("\\", "/")
            assert(home:match("^/") or home:match("^%a:/"), "Invalid Hephaestus location.")
            state = read(home .. "/native.json")
        end
    end
    if not state then
        for _, token in ipairs({"?data", "?user"}) do
            local dir = aegisub.decode_path(token):gsub("\\", "/"):gsub("/+$", "")
            if dir ~= profile and read(dir .. "/Hephaestus/native.json") then return end
        end
        aegisub.register_macro("Hephaestus/Install", script_description, function()
            aegisub.dialog.display({{class="textbox", width=62, height=5, x=0, y=0,
                text="Copy both folders from the offline package into " .. profile .. " and restart Aegisub."}}, {"Close"})
        end)
        return
    end
    local id = state:match('"release"%s*:%s*"([%w]+)"')
    assert(id == "portable" or id and #id == 64 and id:match("^%x+$"), "Invalid Hephaestus release.")
    local root = home .. "/releases/" .. id
    local path = root .. "/automation/include/kite/Hephaestus.lua"
    local file = assert(io.open(path, "rb"), "Missing Hephaestus integration. Copy both folders from the same offline package.")
    local source = file:read("*a")
    file:close()
    local run = assert(loadstring(source, "@" .. path))
    run({profile=profile, home=home, root=root})
end

start()
