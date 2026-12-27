local portable = ...

local function bootstrap()
    local root, home = portable.root, portable.home
    local folder = root .. "/automation/include/"
    local prefix = "hephaestus-local/"
    local modules = {kite=true, ["a-mo"]=true, arch=true, aka=true, l0=true, petzku=true,
        requireffi=true, tstools=true, SubInspector=true, ZF=true, zimg=true, zpolyclipping=true}
    table.pack = table.pack or function(...) return {n=select("#", ...), ...} end
    table.unpack = table.unpack or unpack
    local editor = aegisub.decode_path("?data"):gsub("\\", "/") .. "/automation/include/"
    table.insert(package.loaders, 2, function(name)
        if not name:match("^[%w_%.%-]+$") then return end
        local localModule = modules[name:match("^([%w_%-]+)%.")]
        if not localModule and not editor:find(";", 1, true) then return end
        local base = (localModule and folder or editor) .. name:gsub("%.", "/")
        local extensions = localModule and {".lua", "/init.lua"} or {".lua", ".moon", "/init.lua", "/init.moon"}
        for _, ext in ipairs(extensions) do
            local file = base .. ext
            local input = io.open(file, "rb")
            if input then
                local source = input:read("*a"):gsub("^\239\187\191", "")
                input:close()
                local compile = ext:match("moon$") and require("moonscript.base").loadstring or loadstring
                return assert(compile(source, "@" .. file))
            end
        end
        if localModule then error("Missing local Hephaestus module: " .. name, 0) end
    end)
    package.path = prefix .. "?.lua;" .. package.path
    local ffi = require("ffi")
    local load = ffi.load
    if ffi.os == "Windows" then
        ffi.cdef[[
            int HpWide(unsigned,int,const char *,int,wchar_t *,int) __asm__("MultiByteToWideChar");
            void *HpLoad(const wchar_t *,void *,unsigned) __asm__("LoadLibraryExW");
            void *HpModule(const wchar_t *) __asm__("GetModuleHandleW");
            int HpFree(void *) __asm__("FreeLibrary");
        ]]
    end
    ffi.load = function(name, ...)
        if name:sub(1,#prefix) ~= prefix then return load(name, ...) end
        local path = folder .. name:sub(#prefix+1)
        if ffi.os ~= "Windows" then return load(path, ...) end
        local kernel = load("kernel32")
        local function wide(text)
            local buf = ffi.new("wchar_t[?]", #text+1)
            assert(kernel.HpWide(65001,8,text,-1,buf,#text+1)>0, "Invalid UTF-8 in library path.")
            return buf
        end
        local filename = assert(path:match("([^/]+%.dll)$"))
        local handle = kernel.HpLoad(wide(path:gsub("/", "\\")),nil,0x1100)
        assert(handle ~= nil, "Cannot load " .. path)
        if kernel.HpModule(wide(filename)) ~= handle then
            kernel.HpFree(handle)
            error("A different copy of " .. filename .. " is already loaded.", 0)
        end
        local ok, lib = pcall(load, filename, ...)
        kernel.HpFree(handle)
        if not ok then error(lib, 0) end
        return lib
    end
    package.loaded["kite.Portable"] = portable
    local decode = aegisub.decode_path
    for _, dir in ipairs({decode("?user"), decode("?data"), portable.profile}) do
        local hotkeys = io.open(dir .. "/automation/autoload/kite.Hotkeys.lua", "rb")
        if hotkeys then
            hotkeys:close()
            portable.hotkeys = decode("?user")
            break
        end
    end
    aegisub.decode_path = function(path)
        if path == "?user" or path == "?local" then return home end
        if path:match("^%?user[/\\]") or path:match("^%?local[/\\]") then
            return home .. "/" .. path:match("^%?%w+[/\\](.*)$")
        end
        return decode(path)
    end
    package.loaded["l0.DependencyControl"] = require("kite.LocalModules")
    package.loaded["json"] = require("l0.dkjson")
    package.loaded["dkjson"] = package.loaded["json"]
end

bootstrap()

local function initializeScript()
package.preload["Yutils"] = package.preload["Yutils"] or function() return require("tstools.Yutils") end

script_version = "2.4.0"

local Automatons = require("kite.Automatons")
local lineProgress = require("kite.Core").LineOps.progress

local function reportRows(label, done, total)
    lineProgress(("%s (%d/%d)"):format(label, done, total), total > 0 and 100 * done / total or 100)
end

local function registerAutoBlur()
    local script_name = "Auto Blur"
    local script_description = "Match a sign's \\blur to frame sharpness with fixed or tracked sample points and time-varying blur curves."
    local script_version = "2.4.0"
    local script_namespace = "kite.AutoBlur"

    local function safeInclude(path)
        if type(include) == "function" then pcall(include, path) end
    end

    local KiteCore = require("kite.Core")
    local LineOps = KiteCore.LineOps
    local Media = require("kite.PyBridge").Media
    local AssContext = require("kite.AssContext")
    local KiteUI = require("kite.UI")

    safeInclude("karaskel.lua")

    local autoSettings = KiteUI.settings(script_namespace, script_version, {
        main = {
            radius = 60,
            max_blur = 5.0,
            curve = 0.5,
            quant_step = 0.05,
            smooth = 1,
            min_run = 3,
            trans_ms = 0,
            mode = "Continuous (per-frame \\t)",
            remove_existing = true,
        },
    }, {})

    local function scaledBorderActive(subs)
        for i = 1, #subs do
            local entry = subs[i]
            if entry.class == "info" and tostring(entry.key or ""):lower() == "scaledborderandshadow" then
                local val = tostring(entry.value or ""):lower()
                return val ~= "no" and val ~= "0" and val ~= "false"
            elseif entry.class == "dialogue" then
                break
            end
        end
        return true
    end

    local function stripLeadingBlur(text)
        local parts, nextPos = {}, 1
        for _, section in ipairs(LineOps.scanSections(text)) do
            if section.type == "text" or section.type == "drawing" then break end
            if section.type == "override" then
                parts[#parts + 1] = text:sub(nextPos, section.start - 1)
                local block = LineOps.removeTagCalls(text:sub(section.start, section.finish), {blur = true, be = true})
                local removed
                repeat
                    block, removed = LineOps.mapTagCalls(block, {t = true}, function(call)
                        if not call.value:find("\\", 1, true) then return false end
                    end, {top_level_only = false})
                until removed == 0
                if not block:match("^%{%s*%}$") then parts[#parts + 1] = block end
                nextPos = section.finish + 1
            end
        end
        parts[#parts + 1] = text:sub(nextPos)
        return table.concat(parts)
    end

    local function injectTransform(text, transform)
        if transform == "" then return text end
        local last
        for _, section in ipairs(LineOps.scanSections(text)) do
            if section.type == "text" or section.type == "drawing" then break end
            if section.type == "override" then last = section.finish end
        end
        if last then return text:sub(1, last - 1) .. transform .. text:sub(last) end
        return LineOps.prependTag(text, transform)
    end

    local function getPlayRes(subs)
        if karaskel and type(karaskel.collect_head) == "function" then
            local ok, meta = pcall(karaskel.collect_head, subs, false)
            if ok and meta and meta.res_x and meta.res_y then
                return tonumber(meta.res_x), tonumber(meta.res_y)
            end
        end
        return nil, nil
    end

    local function getVideoSize()
        if aegisub.video_size then
            local ok, w, h = pcall(aegisub.video_size)
            w, h = tonumber(w), tonumber(h)
            if ok and w and h and w > 0 and h > 0 then return w, h end
        end
        local props = aegisub.project_properties() or {}
        local vw = tonumber(props.video_width)
        local vh = tonumber(props.video_height)
        if vw and vh and vw > 0 and vh > 0 then return vw, vh end
        return nil, nil
    end
    local function firstVectorClipPoint(text)
        for _, call in ipairs(LineOps.tagCalls(text, {clip = true, iclip = true})) do
            if call.top_level then
                local inner = call.value:sub(2, -2)
                local scale, path = inner:match("^%s*(%d+)%s*,%s*(.*)$")
                if not path then path, scale = inner, "1" end
                local x, y = path:match("^%s*[mM]%s+([%+%-]?%d*%.?%d+)%s+([%+%-]?%d*%.?%d+)")
                scale = tonumber(scale)
                x, y = KiteCore.finiteNumber(x), KiteCore.finiteNumber(y)
                if x and y and scale and scale >= 1 and scale == math.floor(scale) then
                    local divisor = 2 ^ (scale - 1)
                    if KiteCore.finiteNumber(divisor) then return x / divisor, y / divisor end
                end
            end
        end
    end

    local function autoDetectCoord(subs, line, currentMs)
        local x, y = firstVectorClipPoint(line.text)
        if x then return x, y end
        x, y = AssContext.explicitPosition(line.text, line.end_time - line.start_time, currentMs - line.start_time)
        if x then return x, y end
        return AssContext.defaultPosition(line, {sub = subs})
    end

    local function showError(msg)
        return KiteUI.message(msg)
    end
    local function applyBlur(subs, selectedIndex, line, res, transform)
        local newText = res.remove_existing and stripLeadingBlur(line.text) or line.text
        line = KiteCore.copy(line)
        line.text = injectTransform(newText, transform)
        LineOps.transaction(subs, script_name, function()
            LineOps.checkCancelled()
            subs[selectedIndex] = line
        end)
        local settingsOk, saved, settingsError = pcall(function()
            autoSettings:update("main", res)
            return autoSettings:write()
        end)
        if (not settingsOk or not saved) and aegisub.log then
            aegisub.log("AutoBlur: could not persist settings: %s\n", tostring(settingsOk and settingsError or saved))
        end
        return {selectedIndex}, selectedIndex
    end

    local function nativeBlur(binary, subs, selectedIndex, line, first, last, reference, x, y, defaults)
        local w, h = getVideoSize()
        local px, py = getPlayRes(subs)
        assert(w and h and last > first, "Could not read the video dimensions or frame times.")
        px, py = tonumber(px) or w, tonumber(py) or h
        local point = {(tonumber(x) or px/2) * w/px, (tonumber(y) or py/2) * h/py}
        local times, boundaries, points = {}, {}, {}
        local duration = line.end_time - line.start_time
        local moving = not firstVectorClipPoint(line.text) and line.text:find("\\move(", 1, true)
        for i = first, last - 1 do
            local at = Automatons.frameTime(i) - line.start_time
            times[#times + 1] = at
            boundaries[#boundaries + 1] = Media.msFromFrame(i) - line.start_time
            local sx, sy
            if moving then sx, sy = AssContext.explicitPosition(line.text, duration, at) end
            points[#points + 1] = sx and {sx * w/px, sy * h/py} or point
        end
        local info, styles = {"[Script Info]"}, {"[V4+ Styles]",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"}
        for i = 1, #subs do
            local item = subs[i]
            if item.class == "info" then info[#info+1] = item.raw
            elseif item.class == "style" then styles[#styles+1] = item.raw
            elseif item.class == "dialogue" then break end
        end
        local marker = Automatons.native().randomToken()
        local header = (line.raw or ""):match("^(" .. ("[^,]*,"):rep(9) .. ")")
        assert(header, "The dialogue line has an invalid format.")
        header = header:gsub("^Comment:", "Dialogue:")
        local scale = scaledBorderActive(subs) and py/h or 1
        local settings = {
            editor={head=table.concat(info,"\n") .. "\n\n" .. table.concat(styles,"\n")
                .. "\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
                keep=header .. injectTransform(line.text,marker), strip=header .. injectTransform(stripLeadingBlur(line.text),marker),
                marker=marker, line_start=line.start_time, frame_end=Media.msFromFrame(last), scale=scale, script_size={px,py},
                remove_existing=defaults.remove_existing ~= false},
            samples={first=first,reference=reference,points=points,radius=defaults.radius or 60},
            times_ms=times,boundaries_ms=boundaries,duration_ms=duration,max_blur=(defaults.max_blur or 5)*scale,
            gamma=defaults.curve or 0.5,step=(defaults.quant_step or 0.05)*scale,smooth=defaults.smooth or 1,
            min_run=defaults.min_run or 3,transition_ms=defaults.trans_ms or 0,
            mode=(defaults.mode or ""):find("Continuous") and "continuous" or "discrete",
        }
        local response = Automatons.nativeCall(binary, {"blur"}, settings, {first=first,last=last})
        if not response then return {selectedIndex}, selectedIndex end
        assert(type(response.settings) == "table" and type(response.transform) == "string"
            and response.transform:match("^\\blur"), "Blur returned an invalid response.")
        return applyBlur(subs,selectedIndex,line,response.settings,response.transform)
    end

    local function main(subs, sel)
        if not KiteCore or not LineOps or not Media or not AssContext
            or type(LineOps.selectedLines) ~= "function" or type(LineOps.transaction) ~= "function"
            or type(Media.frameFromMs) ~= "function" or type(Media.msFromFrame) ~= "function"
            or type(Media.exclusiveEndFrame) ~= "function" then
            showError("Missing compatible kite.Core, kite.Core.LineOps, or kite.PyBridge.Media modules.")
            return
        end
        if not aegisub.frame_from_ms or not aegisub.ms_from_frame then
            showError("Load a video and its timecodes before using Blur.")
            return
        end
        local props = aegisub.project_properties() or {}
        if not props.video_file or props.video_file == "" then
            showError("No video open.")
            return
        end
        if #sel ~= 1 then
            showError("Select exactly one line.")
            return
        end

        local records = LineOps.selectedLines(subs, sel, function(candidate)
            return type(candidate) == "table" and candidate.class == "dialogue"
        end, true)
        if not records or #records ~= 1 then
            showError("Select exactly one dialogue line.")
            return
        end
        local selectedIndex = records[1].index
        local line = records[1].line
        local startMs = tonumber(line.start_time)
        local endMs = tonumber(line.end_time)
        if not startMs or not endMs or endMs <= startMs then
            showError("Line has zero or negative duration.")
            return
        end
        local startFrame = Media.frameFromMs(startMs)
        local endFrame = Media.exclusiveEndFrame(startMs, endMs)
        if not startFrame or not endFrame then
            showError("Could not map the selected line to loaded video frames.")
            return
        end
        local currentFrame = tonumber(props.video_position) or startFrame
        if currentFrame < startFrame or currentFrame >= endFrame then
            showError("Move the video playhead inside the line first.\n(The current frame is the reference for tracking offsets and the BG color.)")
            return
        end

        local currentMs = Automatons.frameTime(currentFrame)
        if not currentMs then
            showError("Could not map the current video frame to milliseconds.")
            return
        end
        local autoX, autoY = autoDetectCoord(subs, line, currentMs)
        local binary = Automatons.nativeBinary("autoblur")
        if not binary then
            showError(Automatons.missing("autoblur"))
            return sel
        end
        return nativeBlur(binary, subs, selectedIndex, line, startFrame, endFrame, currentFrame,
            autoX, autoY, autoSettings:values("main"))
    end

    local function canRun(subs, sel)
        return sel and #sel == 1
    end

    if aegisub and aegisub.register_macro then
        Automatons.register("autoblur", {{"",script_description,main,canRun}})
    end
end

local function registerAutoMotion()
    local script_description = "Track a region on the CPU or GPU and save its motion alongside the subtitle file."
    local script_namespace = "kite.AutoMotion"

    local Bridge = require("kite.PyBridge")
    local Lines = require("kite.Core").LineOps
    local Media = Bridge.Media
    local Json = require("l0.dkjson")
    local Copy = Lines.deepCopy
    local LINK_KEY = "_kite_automotion_source"
    local preferences = require("kite.UI").settings(script_namespace, script_version, {native={planar=false,stability=0.25}}, {})
    local Engine
    local AutoMotion = {}

    local function Check(value, message)
        if not value then error(message, 0) end
        return value
    end

    local function Notice(message)
        aegisub.dialog.display({{class="textbox", text=tostring(message), x=0, y=0, width=64, height=9}}, {"Close"})
    end

    local function LoadEngine()
        if not Engine then Engine = require("kite.MotionEngine") end
        Check(type(Engine) == "table" and Engine.api_version == 1 and type(Engine.ApplyTransformTrack) == "function",
            "This version of the motion engine is incompatible with Motion.")
        return Engine
    end

    local function Decode(text)
        local value, _, message = Json.decode(text, 1, nil)
        Check(type(value) == "table", "Could not read the motion data: " .. tostring(message or "invalid JSON"))
        return value
    end

    local function LibraryPaths()
        local folder = Check(Lines.subtitleFolder(true), "Save the ASS file before creating its motion library.")
        return {data=Bridge.joinPath(folder, "AutoMotion Library"),
            index=Bridge.joinPath(folder, "AutoMotion Library.index.json")}
    end

    local function ProjectName()
        return Check(Lines.subtitlePath(), "Save the ASS file before editing its motion history."):match("[^/\\]+$")
    end

    local function RecordPath(paths, id)
        Check(type(id) == "string" and #id <= 96 and id:match("^[%w][%w_.-]*$")
            and not id:find("..", 1, true), "Invalid motion track ID.")
        return Bridge.joinPath(paths.data, id .. ".json")
    end

    local function LoadIndex(paths)
        if not Bridge.fileExists(paths.index) then
            return {format="kite.automotion.index", version=1, entries=setmetatable({}, {__jsontype="array"})}
        end
        local index = Decode(Check(Bridge.readFile(paths.index), "Could not read the motion library index."))
        Check(index.format == "kite.automotion.index" and index.version == 1 and type(index.entries) == "table",
            "Unsupported motion library index.")
        local seen = {}
        for _, entry in ipairs(index.entries) do
            RecordPath(paths, entry.id)
            Check(not seen[entry.id], "The index contains a duplicate track.")
            seen[entry.id] = true
        end
        return index
    end

    local function Records(subs)
        local paths, records = LibraryPaths(), {}
        local project = ProjectName()
        local linked = {}
        for i = 1, #(subs or {}) do
            local line = subs[i]
            local link = line.class == "dialogue" and line.extra and line.extra[LINK_KEY]
            local id = link and link:match("^(.*):%d+$")
            if id then linked[id] = true end
        end
        for _, entry in ipairs(LoadIndex(paths).entries) do
            local path = RecordPath(paths, entry.id)
            local record = Decode(Check(Bridge.readFile(path), "Could not read the track: " .. path))
            Check(record.format == "kite.automotion.motion" and record.version == 1 and record.id == entry.id
                and type(record.ae) == "string" and type(record.sources) == "table", "Invalid motion JSON: " .. path)
            if record.project == project or linked[record.id] then records[#records + 1] = record end
        end
        return records
    end

    local function SaveRecord(record, remove)
        local paths = LibraryPaths()
        local index = LoadIndex(paths)
        local path = RecordPath(paths, record.id)
        local oldIndex = Bridge.fileExists(paths.index) and Check(Bridge.readFile(paths.index), "Could not read the index.") or nil
        local oldRecord = Bridge.fileExists(path) and Check(Bridge.readFile(path), "Could not read the previous track.") or nil
        local position
        for i, entry in ipairs(index.entries) do if entry.id == record.id then position = i; break end end
        if remove then
            Check(position, "The track is no longer in the library.")
            table.remove(index.entries, position)
        else
            local made, message = Bridge.ensureDir(paths.data)
            Check(made, "Could not create the library: " .. tostring(message))
            local entry = {id=record.id, name=record.name}
            if position then index.entries[position] = entry else index.entries[#index.entries + 1] = entry end
        end
        setmetatable(index.entries, {__jsontype="array"})
        local saved = Copy(record)
        saved.index, saved.format = nil, "kite.automotion.motion"
        local indexText, recordText = Json.encode(index), not remove and Json.encode(saved) or nil
        local ok, message = pcall(function()
            if not remove then
                local wrote, why = Bridge.writeFile(path, recordText)
                Check(wrote, "Could not save the track: " .. tostring(why))
            end
            local wrote, why = Bridge.writeFile(paths.index, indexText)
            Check(wrote, "Could not save the index: " .. tostring(why))
            if remove then
                local deleted, reason = Bridge.removeFile(path)
                Check(deleted, "Could not delete the JSON file: " .. tostring(reason))
            end
        end)
        if not ok then
            local failures = {}
            for _, file in ipairs({{path, oldRecord}, {paths.index, oldIndex}}) do
                local restored, why
                if file[2] then restored, why = Bridge.writeFile(file[1], file[2])
                else restored, why = Bridge.removeFile(file[1]) end
                if not restored then failures[#failures + 1] = file[1] .. ": " .. tostring(why) end
            end
            error(tostring(message) .. (#failures > 0 and ("\nCould not restore: " .. table.concat(failures, "\n")) or ""), 0)
        end
    end

    local function Selection(subs, selection)
        local engine = LoadEngine()
        local window, message = engine.SelectionWindow(subs, selection)
        Check(window, message)
        for _, i in ipairs(window.indices) do
            Check(not (subs[i].extra and subs[i].extra[LINK_KEY]),
                "The selection already has a motion track. Use Remove track from selection before applying it again.")
        end
        return window
    end

    local function BuildRequest(subs, selection)
        LibraryPaths()
        local window = Selection(subs, selection)
        Check(window.frame_count >= 2, "Select at least two frames.")
        Check(window.frame_count <= 5000, "The selection exceeds 5,000 frames. Track one scene at a time.")
        local video = Check(Media.projectPath("video"), "Open a video file in Aegisub.")
        local centers = {}
        for frame = window.start_frame, window.end_frame - 1 do
            local a, b = aegisub.ms_from_frame(frame), aegisub.ms_from_frame(frame + 1)
            Check(a and b and b > a, "The video frame times are invalid.")
            centers[#centers + 1] = Automatons.frameTime(frame)
            if #centers % 128 == 0 or #centers == window.frame_count then
                reportRows("Reading frame times", #centers, window.frame_count)
            end
        end
        local fps = window.frame_count * 1000 / (aegisub.ms_from_frame(window.end_frame) - aegisub.ms_from_frame(window.start_frame))
        return {version=1, video=video, start_frame=window.start_frame,
            reference=LoadEngine().ReferenceRowForWindow(window) - 1, centers_ms=centers, fps=fps,
            name="Motion " .. ( #Records(subs) + 1 ) .. " · f" .. window.start_frame}, window
    end

    local function RunBackend(request)
        local native = Check(Automatons.nativeBinary("automotion"), Automatons.missing("automotion"))
        request.decode_video = type(aegisub.get_frame) ~= "function"
        request.device = Automatons.config().device or "auto"
        local saved = preferences:values("native")
        request.stability, request.planar = saved.stability, saved.planar
        aegisub.progress.title("Motion")
        aegisub.progress.task("Adjust the corners in the preview and review the track.")
        aegisub.progress.set(0)
        local range
        if not request.decode_video then range = {first=request.start_frame, last=request.start_frame + #request.centers_ms} end
        local response = Automatons.nativeCall(native, {"motion"}, request, range) or {status="cancelled"}
        if response.settings then
            preferences:update("native", response.settings)
            preferences:write()
        end
        return response
    end

    local function ValidateRecord(record)
        Check(record.version == 1 and record.count and record.count >= 2 and record.count <= 5000
            and record.count == math.floor(record.count), "Invalid sample count.")
        Check(record.reference and record.reference >= 0 and record.reference < record.count
            and record.reference == math.floor(record.reference), "The reference frame falls outside the track.")
        local track, message = LoadEngine().ParseInput(record.ae)
        Check(track and (track.kind == "transform" or track.kind == "perspective"), message or "Invalid After Effects track.")
        Check(#track.samples == record.count and not track.has_interpolation and not track.has_ambiguous_rotation,
            "The After Effects track must contain one sample per frame without gaps.")
        return track
    end

    local function Apply(subs, selection, record, origin, reference)
        local engine = LoadEngine()
        local window = Selection(subs, selection)
        local track = ValidateRecord(record)
        Check(window.start_frame >= origin and window.end_frame <= origin + record.count,
            "The selection extends beyond the track. Align it to the selection start or select the original frame range.")
        window.start_frame = origin
        window.end_frame = origin + record.count
        window.frame_count = record.count
        local options = Copy(engine.DEFAULTS)
        options.reference_frame = reference + 1
        options.optimize_linear, options.optimize_fbf = false, false
        options.cleanup_mode, options.phase_mode = "Off", "Off"
        options.strict_geometry, options.scale_to_script, options.use_source_meta = true, true, true
        options.preserve_perspective = true
        options.mapping_mode = "Selection timeline"
        record = Copy(record)
        local project = ProjectName()
        if record.project ~= project and #record.sources > 0 then
            record.id, record.sources = Bridge.uniqueSuffix(), {}
        end
        record.project = project
        local preservedPerspective
        local selected = Lines.transaction(subs, "AutoMotion: " .. record.name, function()
            local firstSource = #record.sources + 1
            for offset, index in ipairs(window.indices) do
                local sourceId = firstSource + offset - 1
                local line = Copy(subs[index])
                record.sources[sourceId] = Copy(line)
                line.extra = Copy(line.extra or {})
                line.extra[LINK_KEY] = record.id .. ":" .. sourceId
                subs[index] = line
            end
            local apply = track.kind == "perspective" and engine.PerspectiveTrack or engine.ApplyTransformTrack
            local applied, report = apply(subs, window, track, options)
            Check(applied, report or "Motion did not generate any lines.")
            Lines.checkCancelled()
            SaveRecord(record)
            preservedPerspective = report.preserved_perspective
            return report.selection
        end)
        if preservedPerspective and #preservedPerspective > 0 then
            Notice("Motion applied. The original \\fax, \\fay, \\frx and \\fry values were preserved. "
                .. "The \\pos and \\org tags follow the track.\n\nLines: "
                .. table.concat(preservedPerspective, ", ") .. ".")
        end
        return selected
    end

    local function Generate(subs, selection)
        local request = BuildRequest(subs, selection)
        local response = RunBackend(request)
        if response.status == "cancelled" then return selection end
        Check(response.start_frame == request.start_frame and response.count == #request.centers_ms
            and response.reference == request.reference, "The returned track does not match the selected frames.")
        local covered = response.gpu and response.gpu.refinement_frames or 0
        if response.summary and response.summary.references then covered = covered + #response.summary.references - 1 end
        if response.model and response.summary and response.summary.occluded_spans then
            for _, span in ipairs(response.summary.occluded_spans) do covered = covered + span[2] - span[1] + 1 end
        end
        Check(response.gpu and (response.gpu.device == "cuda" or response.gpu.device == "cpu") and covered >= response.count - 1,
            "Motion could not verify tracking for every frame.")
        local occludedSpans = response.summary and response.summary.occluded_spans
        response.id, response.sources, response.created = Bridge.uniqueSuffix(), {}, os.date("%Y-%m-%d %H:%M")
        response.status = nil
        local appliedSel = Apply(subs, selection, response, response.start_frame, response.reference)
        if type(occludedSpans) == "table" and #occludedSpans > 0 then
            local spansText = {}
            for _, sp in ipairs(occludedSpans) do
                spansText[#spansText + 1] = string.format("f%d–%d", response.start_frame + sp[1] - 1, response.start_frame + sp[2] - 1)
            end
            Notice("Motion interpolated the following occluded frames: " .. table.concat(spansText, ", ") .. ".")
        end
        return appliedSel
    end

    local function Restore(subs, selection, record, removeRecord)
        local selected, groups = {}, {}
        if selection then for _, index in ipairs(selection) do selected[index] = true end end
        for i = 1, #subs do
            local line = subs[i]
            local link = line.class == "dialogue" and line.extra and line.extra[LINK_KEY]
            if link then
                local id, sourceId = link:match("^(.*):(%d+)$")
                if id == record.id then
                    sourceId = tonumber(sourceId)
                    Check(record.sources[sourceId], "The original line for this track is missing.")
                    local group = groups[sourceId] or {indices={}, selected=false, intervals={}}
                    group.intervals[#group.intervals + 1] = {line.start_time, line.end_time}
                    group.indices[#group.indices + 1] = i
                    group.selected = group.selected or not selection or selected[i]
                    groups[sourceId] = group
                end
            end
        end
        local actions = {}
        for sourceId, group in pairs(groups) do
            if group.selected then
                table.sort(group.intervals, function(a,b) return a[1] < b[1] end)
                for i = 2, #group.intervals do
                    Check(group.intervals[i][1] >= group.intervals[i-1][2],
                        "Overlapping fragments share a motion ID. Resolve duplicate lines before restoring.")
                end
                for _, index in ipairs(group.indices) do
                    Check(not selection or selected[index], "Select every fragment of each line you want to restore.")
                    actions[#actions + 1] = {index=index, original=index == group.indices[1] and record.sources[sourceId] or nil}
                end
            end
        end
        Check(#actions > 0, "This subtitle file has no lines linked to the track.")
        if removeRecord then
            Check(record.project == ProjectName(), "Use Remove track from selection to restore lines without deleting another project's track.")
        end
        table.sort(actions, function(a, b) return a.index > b.index end)
        return Lines.transaction(subs, "Motion: restore original lines", function()
            local restored = {}
            for _, action in ipairs(actions) do
                if action.original then
                    subs[action.index] = Copy(action.original)
                    restored[#restored + 1] = action.index
                else
                    subs.delete(action.index)
                    for j, index in ipairs(restored) do if index > action.index then restored[j] = index - 1 end end
                end
            end
            table.sort(restored)
            Lines.checkCancelled()
            if removeRecord then SaveRecord(record, true) end
            return restored
        end)
    end

    local function History(subs, selection)
        local records = Records(subs)
        if #records == 0 then Notice("This project has no saved motion tracks."); return selection end
        local labels = {}
        for _, record in ipairs(records) do
            labels[#labels + 1] = string.format("%d. %s · f%d–%d · %s", #labels + 1, record.name, record.start_frame,
                record.start_frame + record.count - 1, record.created or "")
        end
        local exe = Check(Automatons.nativeBinary("automotion"), Automatons.missing("automotion"))
        local reply = Automatons.nativeCall(exe, {"motion", "history"}, {tracks=labels})
        if not reply then return selection end
        Check(type(reply) == "table" and type(reply.index) == "number" and reply.index % 1 == 0
            and reply.index >= 1 and reply.index <= #records
            and (reply.action == "restore" or reply.action == "reapply") and type(reply.align) == "boolean",
            "Project history returned an invalid response.")
        local record = records[reply.index]
        if reply.action == "restore" then return Restore(subs, nil, record, true) end
        local window = Selection(subs, selection)
        local origin = record.start_frame
        if reply.align then
            origin = window.start_frame
        else
            local video = Media.projectPath("video")
            if video and record.source then
                local name = video:match("[^/\\]+$")
                Check(name == record.source.name and Bridge.fileSize(video) == record.source.size,
                    "The current video differs from the track's source. Choose Align to selection start to use this track.")
            end
        end
        return Apply(subs, selection, record, origin, record.reference)
    end

    local function RemoveSelected(subs, selection)
        local ids = {}
        for _, index in ipairs(selection) do
            local line = subs[index]
            local link = line.extra and line.extra[LINK_KEY]
            if link then ids[link:match("^(.*):%d+$")] = true end
        end
        local id = next(ids)
        Check(id and not next(ids, id), "Select fragments from a single track to restore the original lines.")
        for _, record in ipairs(Records(subs)) do
            if record.id == id then return Restore(subs, selection, record, false) end
        end
        error("Could not find the track file in the library alongside the ASS file.", 0)
    end

    local function Guard(callback)
        return function(subs, selection, active)
            local ok, result = pcall(callback, subs, selection, active)
            if ok then return result end
            if aegisub.progress.is_cancelled() then aegisub.cancel() end
            Notice("AutoMotion\n\n" .. tostring(result))
            return selection
        end
    end

    Automatons.register("automotion", {
        {"Track and apply",script_description,Guard(Generate)},
        {"Project history","Reapply or delete a saved motion track.",Guard(History)},
        {"Remove track from selection","Restore the original lines.",Guard(RemoveSelected)},
    })

    AutoMotion.LoadEngine, AutoMotion.BuildRequest, AutoMotion.RunBackend = LoadEngine, BuildRequest, RunBackend
    AutoMotion.Records, AutoMotion.Apply, AutoMotion.Restore = Records, Apply, Restore
    AutoMotion.Generate, AutoMotion.History, AutoMotion.RemoveSelected = Generate, History, RemoveSelected
    AutoMotion.LinkKey = LINK_KEY
    AutoMotion.LibraryPaths, AutoMotion.SaveRecord = LibraryPaths, SaveRecord
    return AutoMotion
end

local function linkedGraphic(line)
    local extra = line.extra
    return extra and (extra._kite_automotion_source or extra["kite.warp.v1"])
end

local function graphicLine(source, copy)
    local line = copy(source)
    if linkedGraphic(source) then
        line.extra = copy(source.extra)
        line.extra._kite_automotion_source = nil
        line.extra["kite.warp.v1"] = nil
    end
    return line
end

local function registerAutoMask()
    local LineOps = require("kite.Core").LineOps
    local AssDrawing = require("kite.ShapeOptimizer").AssDrawing
    local script_name = "Mask"
    local BACKEND_RESPONSE_VERSION = 1
    local maxTimelineFrame = 2147483647
    local copyLine = LineOps.copy
    local finiteNumber = AssDrawing.finiteNumber
    local validShapePath = AssDrawing.validateAutoMaskPath
    local validDrawingLine = AssDrawing.validateAutoMaskLine
    local roundInt = LineOps.round
    local currentVideoFrame
    currentVideoFrame = function()
      local props = LineOps.projectProperties()
      if props.video_position == nil then
        return nil
      end
      local frame = tonumber(props.video_position)
      if not (frame and frame == frame and frame ~= math.huge and frame ~= -math.huge and frame >= 0 and frame <= maxTimelineFrame) then
        return nil
      end
      return math.floor(frame)
    end
    local scriptResolution
    scriptResolution = function(subs, fallbackX, fallbackY)
      local x, y = LineOps.scriptResolution(subs, fallbackX, fallbackY)
      if not (finiteNumber(x) and finiteNumber(y) and x > 0 and y > 0) then
        return nil, nil
      end
      x, y = roundInt(x), roundInt(y)
      if not (x and y and x >= 1 and y >= 1) then
        return nil, nil
      end
      return x, y
    end
    local collectItems
    collectItems = function(subs, sel)
      if not (sel and #sel > 0) then
        return nil, "Select at least one line."
      end
      local records, rejected = LineOps.selectedLines(subs, sel, (function(line)
        return line and line.class == "dialogue" and not line.comment
      end), true)
      if not records then
        return nil, "Every selected row must be an uncommented dialogue line. Invalid rows: " .. tostring(table.concat(rejected, ', ')) .. "."
      end
      local items = { }
      for order, record in ipairs(records) do
        items[#items + 1] = {
          order = order,
          index = record.index,
          line = record.line
        }
      end
      return items
    end
    local validateResult
    validateResult = function(items, result)
      if not (type(result.version) == "number" and result.version == BACKEND_RESPONSE_VERSION) then
        return nil, "Unsupported backend response."
      end
      if result.status == "cancelled" then
        return "cancelled"
      end
      if not (result.status == "ok") then
        return nil, "The backend did not return a valid result."
      end
      local mode = tostring(result.output_mode or "")
      if not (mode == "fill" or mode == "shape" or mode == "clip" or mode == "iclip") then
        return nil, "Unknown output mode: " .. tostring(mode)
      end
      if result.limits ~= nil and type(result.limits) ~= "table" then
        return nil, "The backend limits field is invalid."
      end
      local limits = result.limits or { }
      if limits.max_lines ~= nil then
        local maxLines = finiteNumber(limits.max_lines)
        if not (maxLines and maxLines >= 1 and maxLines == math.floor(maxLines)) then
          return nil, "The backend returned an invalid line limit."
        end
      end
      if not (type(result.regions) == "table") then
        return nil, "The backend regions field is invalid."
      end
      local region_slots = 0
      for key in pairs(result.regions) do
        if not (type(key) == "number" and key == math.floor(key) and key >= 1 and key <= #items) then
          return nil, "The backend returned a sparse region list."
        end
        region_slots = region_slots + 1
      end
      if not (region_slots == #items) then
        return nil, "The backend returned " .. tostring(region_slots) .. " region slots for " .. tostring(#items) .. " inputs."
      end
      local groups = { }
      local group_count = 0
      for regionIndex = 1, #items do
        local group = result.regions[regionIndex]
        if not (type(group) == "table") then
          return nil, "The backend returned a malformed region."
        end
        local order = tonumber(group.order)
        if not (order and order == math.floor(order) and order >= 1 and order <= #items) then
          return nil, "Group without a valid order."
        end
        if groups[order] then
          return nil, "Duplicate result for region " .. tostring(order) .. "."
        end
        if group.stats ~= nil and type(group.stats) ~= "table" then
          return nil, "Region " .. tostring(order) .. " has invalid stats."
        end
        groups[order] = group
        group_count = group_count + 1
      end
      if not (group_count == #items) then
        return nil, "The backend returned " .. tostring(group_count) .. " regions for " .. tostring(#items) .. " inputs."
      end
      for _index_0 = 1, #items do
        local item = items[_index_0]
        local group = groups[item.order]
        if not (group) then
          return nil, "Missing result for region " .. tostring(item.order) .. "."
        end
        if mode == "fill" then
          if not (type(group.lines) == "table" and #group.lines > 0) then
            return nil, "Region " .. tostring(item.order) .. " produced no drawings."
          end
          local count = 0
          for key in pairs(group.lines) do
            if count % 128 == 0 then LineOps.checkCancelled() end
            count = count + 1
            if not (type(key) == "number" and key == math.floor(key) and key >= 1 and key <= #group.lines) then
              return nil, "Region " .. tostring(item.order) .. " contains a sparse drawing list."
            end
          end
          local label = ("Checking patch lines for region %d/%d"):format(item.order, #items)
          reportRows(label, 0, #group.lines)
          for line_number = 1, #group.lines do
            local text = group.lines[line_number]
            if not (validDrawingLine(text)) then
              return nil, "Region " .. tostring(item.order) .. " contains an invalid drawing at line " .. tostring(line_number) .. "."
            end
            if line_number % 128 == 0 or line_number == #group.lines then
              reportRows(label, line_number, #group.lines)
            end
          end
        else
          if not (validShapePath(group.path)) then
            return nil, "Region " .. tostring(item.order) .. " produced no valid contour."
          end
        end
      end
      return {
        mode = mode,
        groups = groups,
        limits = limits
      }
    end
    local stripClips = LineOps.stripClips
    local injectFirstTag = LineOps.prependTag
    local shapeText
    shapeText = function(path)
      return "{\\an7\\pos(0,0)\\fscx100\\fscy100\\frz0\\bord0\\shad0\\p1}" .. tostring(path) .. "{\\p0}"
    end
    local replacementSelection
    replacementSelection = function(items, groups)
      local selection, delta = { }, 0
      for _index_0 = 1, #items do
        local item = items[_index_0]
        local group = groups[item.order]
        local keep = linkedGraphic(item.line) and 1 or 0
        local startIndex = item.index + delta + keep
        for offset = 0, #group.lines - 1 do
          if offset % 128 == 0 then LineOps.checkCancelled() end
          selection[#selection + 1] = startIndex + offset
        end
        delta = delta + #group.lines - 1 + keep
      end
      return selection
    end
    local applyFill
    applyFill = function(subs, items, groups)
      local selection = replacementSelection(items, groups)
      local done = 0
      reportRows("Applying ASS patch", done, #selection)
      for position = #items, 1, -1 do
        local item = items[position]
        local group = groups[item.order]
        local index = item.index
        if linkedGraphic(item.line) then
          index = index + 1
        else
          subs.delete(index)
        end
        for first = 1, #group.lines, 128 do
          local batch = {}
          for lineIndex = first, math.min(first + 127, #group.lines) do
            local line = graphicLine(item.line, copyLine)
            line.text = group.lines[lineIndex]
            line.comment = false
            batch[#batch + 1] = line
          end
          subs.insert(index + first - 1, unpack(batch))
          done = done + #batch
          reportRows("Applying ASS patch", done, #selection)
        end
      end
      return selection
    end
    local applyShape
    applyShape = function(subs, items, groups)
      local selection, offset = { }, 0
      for _index_0 = 1, #items do
        local item = items[_index_0]
        selection[#selection + 1] = item.index + offset + 1
        offset = offset + 1
      end
      for position = #items, 1, -1 do
        LineOps.progress("Inserting contour shapes", (#items - position + 1) / math.max(#items, 1) * 100)
        local item = items[position]
        local line = graphicLine(item.line, copyLine)
        line.layer = math.max(0, math.floor(finiteNumber(line.layer, 0))) + 1
        line.text = shapeText(groups[item.order].path)
        line.comment = false
        subs.insert(item.index + 1, line)
      end
      return selection
    end
    local applyClip
    applyClip = function(subs, items, groups, inverse)
      local selection = { }
      for position, item in ipairs(items) do
        LineOps.progress("Applying clips", position / math.max(#items, 1) * 100)
        local line = copyLine(item.line)
        local tag
        if inverse then
          tag = "\\iclip(" .. tostring(groups[item.order].path) .. ")"
        else
          tag = "\\clip(" .. tostring(groups[item.order].path) .. ")"
        end
        line.text = injectFirstTag(stripClips(line.text), tag)
        subs[item.index] = line
        selection[#selection + 1] = item.index
      end
      return selection
    end
    local applyResult
    applyResult = function(subs, items, parsed)
      local _exp_0 = parsed.mode
      if "fill" == _exp_0 then
        return applyFill(subs, items, parsed.groups)
      elseif "shape" == _exp_0 then
        return applyShape(subs, items, parsed.groups)
      elseif "clip" == _exp_0 then
        return applyClip(subs, items, parsed.groups, false)
      elseif "iclip" == _exp_0 then
        return applyClip(subs, items, parsed.groups, true)
      end
    end
    local function checkGuide(text)
      local count = 0
      for _, call in ipairs(LineOps.tagCalls(text, {clip=true, iclip=true})) do
        count = count + 1
        assert(call.top_level and call.name == "clip" and count == 1, "Mask accepts one static, regular clip per line.")
      end
    end
    local function openMask(subs, sel)
      local binary = assert(Automatons.nativeBinary("automask"), "Install Mask from the Hephaestus installer.")
      local items, reason = collectItems(subs, sel)
      if not items then error(reason, 0) end
      local frameIndex = assert(currentVideoFrame(), "Open a video before running Mask.")
      local config = Automatons.config()
      local regions, styles = {}, nil
      for i, item in ipairs(items) do
        local text = tostring(item.line.text or "")
        checkGuide(text)
        local region = {order=item.order, text=text}
        if text:find("\\p%s*%d") then
          styles = styles or require("kite.AssContext").styleBake.collectStyles(subs)
          local style = styles[item.line.style] or styles.Default
          if style then
            region.style = {scale_x=style.scale_x, scale_y=style.scale_y, angle=style.angle, align=style.align}
          end
        end
        regions[i] = region
      end
      local reply = Automatons.native().withFrame(frameIndex, function(frame)
        assert(frame, "Could not read the current video frame.")
        local w, h = scriptResolution(subs, frame.width, frame.height)
        return Automatons.nativeCall(binary, {"mask"}, {frame=frame, playres={w,h}, regions=regions,
          profile="direct",
          settings={home=config.home,device=config.device or "auto"}})
      end)
      if not reply then return sel, sel[1] end
      local parsed, resultError = validateResult(items, reply)
      if parsed == "cancelled" then return sel, sel[1] end
      assert(parsed, resultError)
      local selection = LineOps.transaction(subs, script_name, function() return applyResult(subs, items, parsed) end)
      return selection, selection[1]
    end
    local validate
    validate = function(subs, sel)
      if not (sel and #sel > 0) then
        return false
      end
      for _index_0 = 1, #sel do
        local index = sel[_index_0]
        local line = subs and subs[index]
        if not (line and line.class == "dialogue" and not line.comment) then
          return false
        end
      end
      return true
    end
    Automatons.register("automask", {{"","Select a region, detect ink or repair the background.",openMask,validate}})
    return
end

local function registerAutoDrawing()
    local script_name        = "Auto Drawing"
    local script_description = "Convert images and SVG files into ASS drawing lines"
    local script_version     = "1.9.0"
    local script_namespace   = "kite.AutoDrawing"

    local PNG2ASS = {}

    local imageFilter = "Images (.png .jpg .jpeg .webp .bmp .tif .tiff .gif .tga .svg)|"
        .. "*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.tif;*.tiff;*.gif;*.tga;*.svg"
    local supportedExtensions = {
        png = true, jpg = true, jpeg = true, webp = true, bmp = true,
        tif = true, tiff = true, gif = true, tga = true, svg = true,
    }
    local maxSequenceLines = 500000
    local maxSequenceChars = 100000000
    local insertChunkSize = 128
    local CANCELLED = "PNG2ASS_CANCELLED"

    local KiteUI = require("kite.UI")
    local PyBridge = require("kite.PyBridge")
    local LineOps = require("kite.Core").LineOps
    local Media = PyBridge.Media
    local AssDrawing = require("kite.ShapeOptimizer").AssDrawing

    local DEFAULTS = {
        mode = "auto",
        trace_profile = "balanced",
        reduction = "medium",
        size_percent = 100,
        rgba_error = 0,
        threshold = 50,
        p_scale = 4,
        simplify = 1.0,
        min_area = 2,
        max_chars = 1000000,
        max_pixels = 40000000,
        denoise = 0,
        position = "0,0",
        x = 0,
        y = 0,
        blur = 0,
        color = "style",
        line_warning = 256,
        svg_precision = 3,
        svg_arc_degrees = 30,
    }

    local MODES = { "auto", "alpha", "white-matte", "dark-matte", "luma", "color" }
    local traceProfiles = { "balanced", "quality", "compact" }
    local POSITIONS = { "0,0", "Active pos", "Manual" }
    local COLORS = { "style", "source" }
    local optionLimits = {
        size_percent = { min = 0.01, max = 100 },
        rgba_error = { min = 0, max = 7, integer = true },
        svg_precision = { min = 0, max = 5, integer = true },
        svg_arc_degrees = { min = 1, max = 90 },
        threshold = { min = 0, max = 100, integer = true },
        p_scale = { min = 1, max = 6, integer = true },
        line_warning = { min = 1, max = maxSequenceLines, integer = true },
        simplify = { min = 0, max = 1000 },
        min_area = { min = 0, max = 1000000000 },
        x = { min = -10000000, max = 10000000 },
        y = { min = -10000000, max = 10000000 },
        blur = { min = 0, max = 100 },
        denoise = { min = 0, max = 50, integer = true },
        max_chars = { min = 1, max = maxSequenceChars, integer = true },
        max_pixels = { min = 1, max = 250000000, integer = true },
    }

    local function listContains(values, wanted)
        for _, value in ipairs(values) do if value == wanted then return true end end
        return false
    end

    local trim = LineOps.trim
    local fileExists = PyBridge.fileExists
    local copyLine = LineOps.copy
    local decodedPath = LineOps.decodedPath

    local finiteNumber = AssDrawing.finiteNumber

    local function normalizeMainOptions(values)
        values = type(values) == "table" and values or {}
        local normalized = {}
        normalized.mode = listContains(MODES, values.mode) and values.mode or DEFAULTS.mode
        normalized.reduction = listContains({"light", "medium", "strong"}, values.reduction) and values.reduction or DEFAULTS.reduction
        normalized.merge_edges = values.merge_edges ~= false
        normalized.trace_profile = listContains(traceProfiles, values.trace_profile) and values.trace_profile or DEFAULTS.trace_profile
        normalized.position = listContains(POSITIONS, values.position) and values.position or DEFAULTS.position
        normalized.color = listContains(COLORS, values.color) and values.color or DEFAULTS.color
        for name, limits in pairs(optionLimits) do
            local value = finiteNumber(values[name]) or DEFAULTS[name]
            value = math.max(limits.min, math.min(limits.max, value))
            if limits.integer then value = LineOps.round(value) end
            normalized[name] = value
        end
        return normalized
    end

    local validAssShapeLine = AssDrawing.validatePng2AssLine

    local function showMessage(message)
        return KiteUI.message(message)
    end
    local function cancelWith(message)
        showMessage(message)
        aegisub.cancel()
    end

    local function cancellationRequested()
        if not aegisub or not aegisub.progress or type(aegisub.progress.is_cancelled) ~= "function" then return false end
        local ok, cancelled = pcall(aegisub.progress.is_cancelled)
        return ok and cancelled == true
    end

    local function setProgress(task, percent)
        if not aegisub or not aegisub.progress then return end
        if task and type(aegisub.progress.task) == "function" then pcall(aegisub.progress.task, tostring(task)) end
        if percent and type(aegisub.progress.set) == "function" then pcall(aegisub.progress.set, math.max(0, math.min(100, percent))) end
    end

    local pngSettings = KiteUI.settings(script_namespace, script_version, {
        native = { advanced=false, pixel=false, color_precision=5, filter_speckle=4, corner=60, simplify=5.0 },
        main = {
            mode = DEFAULTS.mode,
            trace_profile = DEFAULTS.trace_profile,
            reduction = DEFAULTS.reduction,
            size_percent = DEFAULTS.size_percent,
            rgba_error = DEFAULTS.rgba_error,
            merge_edges = true,
            color = DEFAULTS.color,
            threshold = DEFAULTS.threshold,
            p_scale = DEFAULTS.p_scale,
            line_warning = DEFAULTS.line_warning,
            simplify = DEFAULTS.simplify,
            min_area = DEFAULTS.min_area,
            position = DEFAULTS.position,
            x = DEFAULTS.x,
            y = DEFAULTS.y,
            blur = DEFAULTS.blur,
            max_chars = DEFAULTS.max_chars,
            max_pixels = DEFAULTS.max_pixels,
            denoise = DEFAULTS.denoise,
            svg_precision = DEFAULTS.svg_precision,
            svg_arc_degrees = DEFAULTS.svg_arc_degrees,
        },
    }, {})

    local function activePos(text)
        local position = LineOps.position(text)
        local x = position and finiteNumber(position.x) or nil
        local y = position and finiteNumber(position.y) or nil
        if x and y then return x, y end
        return nil, nil
    end

    local function naturalKey(path)
        local name = tostring(path or ""):match("([^\\/]+)$") or tostring(path or "")
        name = name:lower()
        return name:gsub("(%d+)", function(number)
            local significant = number:gsub("^0+", "")
            if significant == "" then significant = "0" end
            return string.format("%08d:%s", #significant, significant)
        end)
    end

    local function normalizePaths(value)
        local paths = {}
        local rejected = {}
        local seen = {}
        local values = type(value) == "table" and value or { value }
        for _, path in ipairs(values) do
            path = type(path) == "string" and trim(path) or ""
            local key = PyBridge.isWindows and path:lower() or path
            local extension = path:lower():match("%.([^.\\/]+)$")
            local unsafeListPath = path:find("[\r\n]") or path:find("%z")
            if path ~= "" and not unsafeListPath and supportedExtensions[extension] and fileExists(path) and not seen[key] then
                seen[key] = true
                paths[#paths + 1] = path
            elseif path ~= "" and (unsafeListPath or not supportedExtensions[extension] or not fileExists(path)) then
                rejected[#rejected + 1] = path
            end
        end
        table.sort(paths, function(left, right)
            local leftKey = naturalKey(left)
            local rightKey = naturalKey(right)
            if leftKey == rightKey then return left:lower() < right:lower() end
            return leftKey < rightKey
        end)
        return paths, rejected
    end

    local function selectPngs()
        local result = aegisub.dialog.open(
            "Select Images",
            "",
            decodedPath("?script") or decodedPath("?user") or ".",
            imageFilter,
            true,
            true
        )
        local paths, rejected = normalizePaths(result)
        if #rejected > 0 then
            cancelWith("Some selected images are missing or unsupported:\n" .. table.concat(rejected, "\n"))
        end
        if #paths == 0 then
            aegisub.cancel()
        end
        return paths
    end

    local function confirmInsertion(lines, bytes)
        local message = string.format("Insert %d drawing lines (%d bytes) into the script?", lines, bytes)
        return aegisub.dialog.display({{class="label", label=message}}, {"Insert", "Cancel"},
            {ok="Insert", close="Cancel"}) == "Insert"
    end

    local ShapeClipper

    local function bakeDrawingClip(tags, drawing)
        local clip = tags:match("\\clip%(([^)]*)%)")
        if not clip then return tags, drawing, false end
        local p = assert(tonumber(tags:match("\\p(%d+)")), "Drawing scale is missing.")
        local x, y = tags:match("\\pos%(([^,]+),([^)]*)%)")
        x, y = assert(finiteNumber(x)), assert(finiteNumber(y))
        local clipScale, clipPath = clip:match("^%s*(%d+)%s*,%s*(m%s.+)$")
        if not clipPath then clipScale, clipPath = 1, clip:match("^%s*(m%s.+)$") end
        if not clipPath then
            local coords = {}
            for value in clip:gmatch("[^,]+") do coords[#coords + 1] = assert(finiteNumber(trim(value)), "Invalid rectangle clip.") end
            assert(#coords == 4, "Unsupported SVG clip.")
            clipPath = string.format("m %.6f %.6f l %.6f %.6f %.6f %.6f %.6f %.6f", coords[1], coords[2], coords[3], coords[2], coords[3], coords[4], coords[1], coords[4])
        end

        local drawScale = 2 ^ (p - 1)
        local screenScale = 2 ^ (tonumber(clipScale) - 1)
        local subject = AssDrawing.mapCoordinates(drawing, function(a, b) return a * 32 / drawScale, b * 32 / drawScale end, 6)
        local cutter = AssDrawing.mapCoordinates(clipPath, function(a, b) return (a / screenScale - x) * 32, (b / screenScale - y) * 32 end, 6)
        ShapeClipper = ShapeClipper or require("ZF.main.2D.clipper").CLIPPER

        local outside = ShapeClipper(subject, cutter, true):clipper("difference", "non_zero"):build()
        if trim(outside) ~= "" then
            local clipped = ShapeClipper(subject, cutter, true):clipper("intersection", "non_zero"):build(nil, 1, 6)
            if trim(clipped) == "" then return tags, nil, true end
            drawing = AssDrawing.mapCoordinates(clipped, function(a, b) return a * drawScale / 32, b * drawScale / 32 end, 6)
        end
        return tags:gsub("\\clip%b()", ""), drawing, true
    end

    local function removeStyleDefaults(tags, style)
        if not style then return tags end

        if tags:find("\\t%(") or tags:find("\\r") then return tags end
        local defaults = {
            an = style.align, bord = style.outline, shad = style.shadow,
            fscx = style.scale_x, fscy = style.scale_y, frz = style.angle,
            frx = 0, fry = 0, fax = 0, fay = 0, pbo = 0, blur = 0, be = 0,
        }
        local function hex(value)
            local digits = type(value) == "string" and value:match("&?[Hh]([%x]+)&?")
            return digits and tonumber(digits, 16) or nil
        end
        for channel = 1, 4 do
            local color = hex(style["color" .. channel])
            if color then
                defaults[channel .. "c"] = color % 16777216
                defaults[channel .. "a"] = math.floor(color / 16777216) % 256
            end
        end
        local entries, last = {}, {}
        for name, value in tags:gmatch("\\([1-4]?[a-z]+)([^\\]*)") do
            if name == "c" then name = "1c" end
            entries[#entries + 1] = { name = name, value = value }
            if defaults[name] ~= nil then last[name] = #entries end
        end
        local border = last.bord and finiteNumber(trim(entries[last.bord].value)) or style.outline
        local shadow = last.shad and finiteNumber(trim(entries[last.shad].value)) or style.shadow
        local noBorder = tonumber(style.borderstyle) == 1 and border == 0 and not tags:find("\\[xy]bord")
        local noShadow = shadow == 0 and not tags:find("\\[xy]shad")
        local output = {}
        for index, entry in ipairs(entries) do
            local name, value = entry.name, entry.value
            local isHex = name:match("^[1-4][ac]$")
            local numeric = isHex and hex(value) or finiteNumber(trim(value))
            if name == "alpha" then
                local alpha = hex(value)
                for channel = 1, 4 do defaults[channel .. "a"] = alpha end
            end
            local redundant = defaults[name] ~= nil and numeric ~= nil and math.abs(numeric - defaults[name]) < 0.0000001

            local repeated = last[name] and last[name] ~= index and not name:match("^[1-4]a$")
            local invisible = noBorder and (name == "3a" or name == "3c") or noShadow and (name == "4a" or name == "4c")
            if not redundant and not repeated and not invisible then output[#output + 1] = "\\" .. name .. value end
            if not repeated and defaults[name] ~= nil and numeric ~= nil then defaults[name] = numeric end
        end
        return table.concat(output)
    end

    local function prepareDrawings(subs, groups, source, jobs)
        local styles, clipped, softClips = {}, 0, false
        for i = 1, #subs do
            local line = subs[i]
            if line.class == "style" then styles[line.name] = line end
        end
        for groupIndex, group in ipairs(groups) do
            local target = jobs and jobs[groupIndex].line or source
            local prepared = {}
            for _, text in ipairs(group) do
                if cancellationRequested() then error(CANCELLED, 0) end
                local tags, drawing = text:match("^%{([^}]*)%}%s*(.-)%s*%{\\p0%}%s*$")
                assert(tags and drawing, "Expected a generated ASS drawing.")
                local oldTags, hadClip = tags
                tags, drawing, hadClip = bakeDrawingClip(tags, drawing)
                if hadClip then
                    clipped = clipped + 1
                    for name, value in oldTags:gmatch("\\([a-z]+)([%d%.]+)") do
                        if (name == "blur" or name == "bord") and tonumber(value) > 0 then softClips = true end
                    end
                end
                if drawing then
                    tags = removeStyleDefaults(tags, styles[target.style])
                    local line = "{" .. tags .. "}" .. drawing .. "{\\p0}"
                    assert(validAssShapeLine(line), "Postprocessed ASS drawing is invalid.")
                    prepared[#prepared + 1] = line
                end
            end
            groups[groupIndex] = prepared
        end
        return clipped, softClips
    end

    local function makeShapeLine(source, assText, startTime, endTime)
        local line = graphicLine(source, copyLine)
        line.comment = false
        line.layer = (tonumber(source.layer) or 0) + 1
        line.text = assText
        if startTime ~= nil then line.start_time = startTime end
        if endTime ~= nil then line.end_time = endTime end
        return line
    end

    local function selectedDialogueRecords(subs, sel)
        local records, rejected = LineOps.selectedLines(subs, sel, function(line)
            return line and line.class == "dialogue" and not line.comment
        end, true)
        if not records or #records == 0 then
            local suffix = rejected and #rejected > 0 and (" Invalid rows: " .. table.concat(rejected, ", ")) or ""
            return nil, "Select only uncommented dialogue lines." .. suffix
        end
        return records
    end

    local frameFromMs = Media.frameFromMs
    local msFromFrame = Media.msFromFrame

    local function buildFrameJobs(subs, sel)
        if not aegisub or not aegisub.frame_from_ms or not aegisub.ms_from_frame then return nil, "A loaded video is required to map images to frames." end
        local records, message = selectedDialogueRecords(subs, sel)
        if not records then return nil, message end
        local jobs = {}
        for _, record in ipairs(records) do
            if cancellationRequested() then return nil, CANCELLED end
            local lineStart = finiteNumber(record.line.start_time)
            local lineEnd = finiteNumber(record.line.end_time)
            if not lineStart or not lineEnd or lineEnd <= lineStart then
                return nil, "Selected row " .. tostring(record.index) .. " has invalid timing."
            end
            local startFrame = frameFromMs(lineStart)
            local endFrame = Media.exclusiveEndFrame(lineStart, lineEnd)
            if not startFrame then return nil, "Could not read frame timing from selected row " .. tostring(record.index) .. "." end
            if not endFrame then return nil, "Selected row " .. tostring(record.index) .. " does not cover a video frame." end
            startFrame = math.floor(startFrame)
            endFrame = math.floor(endFrame)
            for frame = startFrame, endFrame - 1 do
                if #jobs % insertChunkSize == 0 and cancellationRequested() then return nil, CANCELLED end
                local startMs = msFromFrame(frame)
                local endMs = msFromFrame(frame + 1)
                if not startMs or not endMs or endMs <= startMs then return nil, "Invalid frame timing at frame " .. tostring(frame) .. "." end
                startMs = math.max(startMs, lineStart)
                endMs = math.min(endMs, lineEnd)
                if endMs <= startMs then return nil, "Selected row " .. tostring(record.index) .. " has an empty frame intersection." end
                jobs[#jobs + 1] = {
                    index = record.index,
                    line = record.line,
                    frame = frame,
                    start_time = startMs,
                    end_time = endMs,
                    sequence_index = #jobs + 1,
                }
            end
        end
        if #jobs == 0 then return nil, "The selected lines do not cover any frames." end
        return jobs
    end

    local function insertOperationsCancellable(subs, operations)
        local total = 0
        for _, operation in ipairs(operations) do total = total + #(operation.lines or {}) end
        local completed = 0
        local descending = {}
        for _, operation in ipairs(operations) do descending[#descending + 1] = operation end
        table.sort(descending, function(left, right) return left.index > right.index end)
        for _, operation in ipairs(descending) do
            local offset = 0
            while offset < #operation.lines do
                if cancellationRequested() then error(CANCELLED, 0) end
                local chunk = {}
                local last = math.min(#operation.lines, offset + insertChunkSize)
                for position = offset + 1, last do chunk[#chunk + 1] = operation.lines[position] end
                subs.insert(operation.index + offset, unpack(chunk))
                offset = last
                completed = completed + #chunk
                setProgress("Inserting ASS lines", completed / math.max(1, total) * 100)
            end
        end
        local ascending = {}
        for _, operation in ipairs(operations) do ascending[#ascending + 1] = operation end
        table.sort(ascending, function(left, right) return left.index < right.index end)
        local inserted = {}
        local shift = 0
        for _, operation in ipairs(ascending) do
            local first = operation.index + shift
            for offset = 0, #operation.lines - 1 do inserted[#inserted + 1] = first + offset end
            shift = shift + #operation.lines
        end
        return inserted
    end

    local function insertShapes(subs, index, assLines)
        local source = copyLine(subs[index])
        local lines = {}
        for position, assText in ipairs(assLines) do
            if position % insertChunkSize == 0 and cancellationRequested() then error(CANCELLED, 0) end
            lines[#lines + 1] = makeShapeLine(source, assText)
        end
        return LineOps.transaction(subs, script_name, function()
            return insertOperationsCancellable(subs, { { index = index + 1, lines = lines } })
        end)
    end

    local function insertSequenceShapes(subs, jobs, frames)
        local grouped = {}
        local order = {}
        for jobIndex, job in ipairs(jobs) do
            if jobIndex % insertChunkSize == 0 and cancellationRequested() then error(CANCELLED, 0) end
            local assLines = frames[job.sequence_index]
            if not assLines then return nil, "Missing converted shape for frame " .. tostring(job.sequence_index) .. "." end
            if not grouped[job.index] then grouped[job.index] = {}; order[#order + 1] = job.index end
            for _, assText in ipairs(assLines) do
                grouped[job.index][#grouped[job.index] + 1] = makeShapeLine(job.line, assText, job.start_time, job.end_time)
            end
        end
        table.sort(order)
        local operations = {}
        for _, index in ipairs(order) do
            if #grouped[index] > 0 then operations[#operations + 1] = { index = index + 1, lines = grouped[index] } end
        end
        if #operations == 0 then return {} end
        return LineOps.transaction(subs, script_name, function() return insertOperationsCancellable(subs, operations) end)
    end

    function PNG2ASS.Main(subs, sel, activeLine)
        local records, selectionError = selectedDialogueRecords(subs, sel)
        if not records then cancelWith(selectionError) end
        local index = records[1].index
        for _, record in ipairs(records) do
            if record.index == activeLine then index = record.index; break end
        end
        local line = subs[index]
        local native = Automatons.nativeBinary("png2ass")
        if not native then cancelWith(Automatons.missing("png2ass")) end
        local imagePaths = selectPngs()
        local frameJobs
        if #imagePaths > 1 then
            local message
            frameJobs, message = buildFrameJobs(subs, sel)
            if not frameJobs then cancelWith(message) end
            if #imagePaths ~= #frameJobs then
                cancelWith("Image count does not match selected frame count.\n\nImages: " .. tostring(#imagePaths) .. "\nFrames: " .. tostring(#frameJobs))
            end
        end
        local sequence = {}
        for i = 2, #imagePaths do sequence[#sequence+1] = imagePaths[i] end
        local saved = normalizeMainOptions(pngSettings:values("main"))
        local prefs = pngSettings:values("native")
        local activeX, activeY = activePos(line.text)
        local x, y = 0, 0
        if saved.position == "Manual" then x, y = saved.x, saved.y
        elseif saved.position == "Active pos" then x, y = activeX or 0, activeY or 0 end
        local styleColor
        for i = 1, #subs do
            local style = subs[i]
            if style.class == "style" and style.name == line.style then
                local hex = tostring(style.color1):match("[Hh]([%x]+)")
                if hex then styleColor = tonumber(hex,16) % 16777216 end
                break
            end
            if style.class == "dialogue" then break end
        end
        local request = {
            source=imagePaths[1], x=x, y=y,
            advanced=prefs.advanced, options=saved, style_color=styleColor,
            active_position=activeX and activeY and {activeX,activeY} or nil,
            pixel=prefs.pixel, color_precision=prefs.color_precision, filter_speckle=prefs.filter_speckle,
            corner=prefs.corner, simplify=prefs.simplify, ffmpeg=Automatons.tool("ffmpeg")
        }
        if #sequence > 0 then request.sequence=sequence end
        local reply = Automatons.nativeCall(native, {"drawing"}, request)
        if not reply then return sel, activeLine end
        local groups = frameJobs and reply.frames or {reply.lines}
        assert(type(groups) == "table" and #groups == #imagePaths, "Drawing returned an invalid frame count.")
        local total, bytes = 0, 0
        for _, lines in ipairs(groups) do
            assert(type(lines) == "table", "Drawing returned an invalid frame.")
            for _, text in ipairs(lines) do
                assert(type(text) == "string" and validAssShapeLine(text), "Drawing returned invalid ASS geometry.")
            end
        end
        prepareDrawings(subs, groups, line, frameJobs)
        for _, lines in ipairs(groups) do
            total = total + #lines
            for _, text in ipairs(lines) do bytes = bytes + #text end
        end
        if total > maxSequenceLines or bytes > maxSequenceChars then
            cancelWith("Drawing exceeds the maximum ASS output size.")
        end
        if total == 0 then return sel, activeLine end
        local limits = reply.options or saved
        if (total > limits.line_warning or bytes > limits.max_chars) and not confirmInsertion(total, bytes) then aegisub.cancel() end
        local inserted, message
        if frameJobs then inserted, message = insertSequenceShapes(subs, frameJobs, groups)
        else inserted, message = insertShapes(subs, index, groups[1]) end
        if not inserted then cancelWith(message) end
        if type(reply.settings) == "table" then
            if type(reply.options) == "table" then pngSettings:update("main",reply.options) end
            pngSettings:update("native",reply.settings)
            local written,reason=pngSettings:write()
            if not written then showMessage(tostring(reason)) end
        end
        return inserted, inserted[1] or activeLine
    end

    function PNG2ASS.CanRun(subs, sel)
        local records = selectedDialogueRecords(subs, sel)
        return records ~= nil
    end

    PNG2ASS.main = PNG2ASS.Main
    PNG2ASS.can_run = PNG2ASS.CanRun

    if aegisub and aegisub.register_macro then
        Automatons.register("png2ass", {{"",script_description,PNG2ASS.Main,PNG2ASS.CanRun}})
    end

    return PNG2ASS
end

local function registerAutoTiming()
    local function createTiming()
    local M = {}
    local KiteUI = require("kite.UI")
    local Timing = require("kite.Timing")
    local Kite = {Core=require("kite.Core"), PyBridge=require("kite.PyBridge")}
    Kite.LineOps, Kite.Media = Kite.Core.LineOps, Kite.PyBridge.Media
    local defaultConfig = {

        keyframe_suffix     = "_keyframes.log",

        lazyt_mode            = "Full Timing",
        lazyt_lead_in_ms      = 120,
        lazyt_lead_out_ms     = 420,
        lazyt_max_lead_out_ms = 800,
        lazyt_max_lead_in_ms  = 400,
        lazyt_kf_end_range_ms = 800,
        lazyt_kf_start_range_ms = 400,
        lazyt_kf_back_ms      = 100,
        lazyt_duration_floor_ms = 500,
        lazyt_cps_flag        = 28,
        lazyt_skip_signs      = true,
        lazyt_show_stats      = true,
        lazyt_style_filter    = "All",
        lazyt_extra_style     = "",
        lazyt_smooth_ms       = 10,
        lazyt_auto_otsu       = true,
        lazyt_fill_gap_ms     = 60,
        lazyt_min_island_ms   = 60,
        lazyt_outer_search_ms = 0,
        lazyt_edge_spill      = true,
        at_detector           = "Lazy",

        scream_avg_db        = -13,
        scream_sample_db     = -17,
        scream_loud_ratio    = 35,
        scream_min_samples   = 3,
        scream_robust_z      = 0.50,
        scream_clean_previous = true,
    }
    local loudKeys = {"scream_avg_db", "scream_sample_db", "scream_loud_ratio", "scream_min_samples", "scream_robust_z", "scream_clean_previous"}

    local currentConfig = {}
    local settings = KiteUI.settings("kite.AutoTiming", "1.0.0", {main=defaultConfig}, {})
    local function resolveConfig()
        currentConfig = settings:values("main")
    end
    local function saveConfig()
        settings:update("main", currentConfig)
        return settings:write()
    end
    resolveConfig()
    local function normalizeNumber(v, fallback)
        local number = tonumber(v)
        if not number or number ~= number or math.abs(number) == math.huge then return fallback end
        return number
    end
    local trimText, roundNumber = Kite.Core.trim, Kite.Core.roundTo
    local function getKeyframes()
        if aegisub and type(aegisub.keyframes) == "function" then
            local ok, k = pcall(aegisub.keyframes)
            if ok and type(k) == "table" then table.sort(k); return k end
        end
        return nil
    end

    local msToFrame, frameToMs = Kite.Media.frameFromMs, Kite.Media.msFromFrame

    local function collectStyles(subs, sel)
        local st, seen = { "All", "All Default", "Default+Alt" }, {}
        for _, i in ipairs(sel) do
            if subs[i].class == "dialogue" and not seen[subs[i].style] then
                seen[subs[i].style] = true; st[#st+1] = subs[i].style
            end
        end
        return st
    end

    do

    local VTMOD

    local function getVT()
    if VTMOD then return VTMOD end

    local DEFAULTS = {
        lead_in_ms        = defaultConfig.lazyt_lead_in_ms,
        lead_out_ms       = defaultConfig.lazyt_lead_out_ms,
        max_lead_out_ms   = defaultConfig.lazyt_max_lead_out_ms,
        max_lead_in_ms    = defaultConfig.lazyt_max_lead_in_ms,
        kf_end_range_ms   = defaultConfig.lazyt_kf_end_range_ms,
        kf_start_range_ms = defaultConfig.lazyt_kf_start_range_ms,
        kf_back_ms        = defaultConfig.lazyt_kf_back_ms,
        duration_floor_ms = defaultConfig.lazyt_duration_floor_ms,
        cps_flag          = defaultConfig.lazyt_cps_flag,
        skip_signs        = defaultConfig.lazyt_skip_signs,
        show_stats        = defaultConfig.lazyt_show_stats,
        style_filter      = defaultConfig.lazyt_style_filter,
        extra_style       = defaultConfig.lazyt_extra_style,

        smooth_ms          = defaultConfig.lazyt_smooth_ms,
        auto_otsu          = defaultConfig.lazyt_auto_otsu,
        fill_gap_ms        = defaultConfig.lazyt_fill_gap_ms,
        min_island_ms      = defaultConfig.lazyt_min_island_ms,
        outer_search_ms    = defaultConfig.lazyt_outer_search_ms,
        edge_spill_cleanup = defaultConfig.lazyt_edge_spill,

        hist_bins                  = 96,
        floor_percentile           = 5,
        peak_percentile            = 95,
        sensitivity_per_mille      = 120,
        edge_near_ms               = 20,
        spill_mass_per_mille       = 300,
        spill_gap_factor_per_mille = 1000,
        min_voice_ms               = 50,
    }

    local configKeys = {
        lead_in_ms        = "lazyt_lead_in_ms",
        lead_out_ms       = "lazyt_lead_out_ms",
        max_lead_out_ms   = "lazyt_max_lead_out_ms",
        max_lead_in_ms    = "lazyt_max_lead_in_ms",
        kf_end_range_ms   = "lazyt_kf_end_range_ms",
        kf_start_range_ms = "lazyt_kf_start_range_ms",
        kf_back_ms        = "lazyt_kf_back_ms",
        duration_floor_ms = "lazyt_duration_floor_ms",
        cps_flag          = "lazyt_cps_flag",
        skip_signs        = "lazyt_skip_signs",
        show_stats        = "lazyt_show_stats",
        style_filter      = "lazyt_style_filter",
        extra_style       = "lazyt_extra_style",
        smooth_ms          = "lazyt_smooth_ms",
        auto_otsu          = "lazyt_auto_otsu",
        fill_gap_ms        = "lazyt_fill_gap_ms",
        min_island_ms      = "lazyt_min_island_ms",
        outer_search_ms    = "lazyt_outer_search_ms",
        edge_spill_cleanup = "lazyt_edge_spill",
    }

    local TUNE = {
        stack_eps_ms    = 40,
        keep_min_out_ms = 200,
        flash_gap_ms    = 250,
        cap_grace_ms    = 120,
        frame_grace_ms  = 45,
        min_event_ms    = 10,
    }

    local guiBounds = {
        lead_in_ms        = { min = 0 },
        lead_out_ms       = { min = 0 },
        max_lead_out_ms   = { min = 0 },
        max_lead_in_ms    = { min = 0 },
        kf_end_range_ms   = { min = 0 },
        kf_start_range_ms = { min = 0 },
        kf_back_ms        = { min = 0 },
        cps_flag          = { min = 1 },
        duration_floor_ms = { min = 0 },
        smooth_ms         = { min = 1 },
        fill_gap_ms       = { min = 0 },
        min_island_ms     = { min = 1 },
        outer_search_ms   = { min = 0 },
    }

    local function trim(s)
        return trimText(s or "")
    end

    local function round(x)
        return roundNumber(tonumber(x) or 0)
    end

    local function clamp(x, lo, hi)
        if x < lo then return lo end
        if x > hi then return hi end
        return x
    end

    local function lowerBound(list, value)
        local lo, hi = 1, #list + 1
        while lo < hi do
            local mid = math.floor((lo + hi) / 2)
            if list[mid] < value then lo = mid + 1 else hi = mid end
        end
        return lo
    end

    local function overlapLength(a0, a1, b0, b1)
        return math.min(a1, b1) - math.max(a0, b0)
    end

    local function progress(task, pct)
        if aegisub and aegisub.progress then
            if task and aegisub.progress.task then pcall(aegisub.progress.task, task) end
            if pct and aegisub.progress.set then pcall(aegisub.progress.set, pct) end
        end
    end

    local function saveAutoTimingConfig(c)
        for key, configKey in pairs(configKeys) do currentConfig[configKey] = c[key] end
        return saveConfig()
    end

    local function normalizeAutoTimingConfig(c)
        for k, v in pairs(DEFAULTS) do
            if c[k] == nil or type(c[k]) ~= type(v) then c[k] = v end
        end
        for k, b in pairs(guiBounds) do
            c[k] = math.max(b.min, round(normalizeNumber(c[k]) or DEFAULTS[k]))
        end
        if c.max_lead_out_ms < c.lead_out_ms then c.max_lead_out_ms = c.lead_out_ms end
        if c.max_lead_in_ms < c.lead_in_ms then c.max_lead_in_ms = c.lead_in_ms end
        return c
    end

    local function getAutoTimingConfig()
        local c = {}
        for k, v in pairs(DEFAULTS) do c[k] = v end
        for key, configKey in pairs(configKeys) do
            if currentConfig[configKey] ~= nil then c[key] = currentConfig[configKey] end
        end
        return normalizeAutoTimingConfig(c)
    end

    local function visibleAutoTimingText(text)
        if Kite.LineOps then return trim(Kite.LineOps.visibleText(text)) end
        local s = tostring(text or "")
        s = s:gsub("{[^}]*}", "")
        s = s:gsub("\\[Nn]", " ")
        s = s:gsub("\\h", " ")
        return trim(s)
    end

    local function utf8Length(s)
        s = tostring(s or "")
        local _, continuation = s:gsub("[\128-\191]", "")
        return #s - continuation
    end

    local function readableCharacters(text)
        local clean = visibleAutoTimingText(text)
        clean = clean:gsub("[%s%p]", "")
        clean = clean:gsub("\194\191", ""):gsub("\194\161", ""):gsub("\226\128\166", "")
        return utf8Length(clean)
    end

    local function styleMatches(style, flt, extra)
        flt = tostring(flt or "All")
        if flt == "" or flt == "All" then return true end
        style = tostring(style or "")
        local extraHit = extra ~= nil and extra ~= "" and style == extra
        local lowerStyle = style:lower()
        if flt == "All Default" then return lowerStyle:find("defa", 1, true) ~= nil or extraHit end
        if flt == "Default+Alt" then
            return lowerStyle:find("defa", 1, true) ~= nil or lowerStyle:find("alt", 1, true) ~= nil or extraHit
        end
        return style == flt or extraHit
    end

    local function isSpoken(line, cfg)
        if not line or line.comment then return false end
        local raw = tostring(line.text or "")
        if Kite.LineOps and Kite.LineOps.hasDrawing(raw) then return false end
        if trim(raw) ~= "" and visibleAutoTimingText(raw) == "" then return false end
        local effect = tostring(line.effect or ""):lower()
        if effect:find("template", 1, true) or effect:find("karaoke", 1, true) or effect:find("code", 1, true) then return false end
        if cfg.skip_signs then
            if raw:match("{[^}]*\\[kK][fo]?%s*%d") then return false end
            local style = tostring(line.style or ""):lower()
            if style:find("sign", 1, true) or style:find("kara", 1, true) or style:find("fx", 1, true) then return false end
        end
        if not styleMatches(line.style, cfg.style_filter, cfg.extra_style) then return false end
        return true
    end

    local parseWaveformJson = require("kite.Timing").Waveform.read

    local function smoothAt(wave, pointIndex, leftWindow, rightWindow)
        local n = wave.n
        if pointIndex < 1 then pointIndex = 1 end
        if pointIndex > n then pointIndex = n end
        local l = pointIndex - leftWindow
        local r = pointIndex + rightWindow
        if l < 1 then l = 1 end
        if r > n then r = n end
        return (wave.prefix[r] - wave.prefix[l - 1]) / (r - l + 1)
    end

    local function percentile(values, p)
        local n = #values
        if n == 0 then return 0 end
        local tmp = {}
        for i = 1, n do tmp[i] = values[i] end
        table.sort(tmp)
        if n == 1 then return tmp[1] end
        local pos = 1 + (n - 1) * p / 100
        local lo = math.floor(pos)
        local hi = math.ceil(pos)
        if lo < 1 then lo = 1 end
        if hi > n then hi = n end
        if lo == hi then return tmp[lo] end
        local frac = pos - lo
        return tmp[lo] * (1 - frac) + tmp[hi] * frac
    end

    local function otsuThreshold(values, bins)
        local n = #values
        if n == 0 then return 0 end
        bins = math.max(16, bins or 96)
        local lo = percentile(values, 1)
        local hi = percentile(values, 99)
        if hi <= lo then
            local sum = 0
            for i = 1, n do sum = sum + values[i] end
            return sum / n
        end
        local hist = {}
        for i = 1, bins do hist[i] = 0 end
        local span = hi - lo
        for i = 1, n do
            local v = values[i]
            if v < lo then v = lo end
            if v > hi then v = hi end
            local idx = math.floor(((v - lo) / span) * (bins - 1)) + 1
            if idx < 1 then idx = 1 end
            if idx > bins then idx = bins end
            hist[idx] = hist[idx] + 1
        end
        local centers = {}
        local total = 0
        local sumTotal = 0
        for i = 1, bins do
            centers[i] = lo + (i - 0.5) * span / bins
            total = total + hist[i]
            sumTotal = sumTotal + hist[i] * centers[i]
        end
        if total == 0 then return (lo + hi) / 2 end
        local wB = 0
        local sumB = 0
        local bestVar = -1
        local bestThr = centers[1]
        for i = 1, bins do
            wB = wB + hist[i]
            sumB = sumB + hist[i] * centers[i]
            local wF = total - wB
            if wB > 0 and wF > 0 then
                local meanB = sumB / wB
                local meanF = (sumTotal - sumB) / wF
                local diff = meanB - meanF
                local between = wB * wF * diff * diff
                if between > bestVar then
                    bestVar = between
                    bestThr = centers[i]
                end
            end
        end
        return bestThr
    end

    local function buildRuns(mask)
        local runs = {}
        local n = #mask
        local i = 1
        while i <= n do
            local v = mask[i]
            local j = i + 1
            while j <= n and mask[j] == v do j = j + 1 end
            runs[#runs + 1] = { v = v, a = i, b = j - 1 }
            i = j
        end
        return runs
    end

    local function morphMask(mask, fillGap, minIsland)
        local runs = buildRuns(mask)
        for r = 2, #runs - 1 do
            local run = runs[r]
            if (not run.v) and (run.b - run.a + 1) <= fillGap and runs[r - 1].v and runs[r + 1].v then
                for i = run.a, run.b do mask[i] = true end
            end
        end
        runs = buildRuns(mask)
        for r = 1, #runs do
            local run = runs[r]
            if run.v and (run.b - run.a + 1) < minIsland then
                for i = run.a, run.b do mask[i] = false end
            end
        end
    end

    local function buildComponents(mask, values, threshold, L0, pointMs)
        local comps = {}
        local runs = buildRuns(mask)
        for r = 1, #runs do
            local run = runs[r]
            if run.v then
                local mass = 0
                local maxv = -1e100
                for i = run.a, run.b do
                    local v = values[i]
                    local excess = v - threshold
                    if excess > 0 then mass = mass + excess end
                    if v > maxv then maxv = v end
                end
                local aMs = (L0 + run.a - 1) * pointMs
                local bMs = (L0 + run.b) * pointMs
                comps[#comps + 1] = {
                    a = aMs,
                    b = bMs,
                    duration = bMs - aMs,
                    mass = mass,
                    maxv = maxv
                }
            end
        end
        return comps
    end

    local function removeEdgeSpill(comps, startMs, endMs, cfg)
        if #comps <= 1 or not cfg.edge_spill_cleanup then return comps end
        local maxMass = 0
        for i = 1, #comps do
            if comps[i].mass > maxMass then maxMass = comps[i].mass end
        end
        if maxMass <= 0 then return comps end
        local massRatio = (cfg.spill_mass_per_mille or 300) / 1000.0
        local gapFactor = (cfg.spill_gap_factor_per_mille or 1000) / 1000.0
        local edgeNear = cfg.edge_near_ms or 20
        while #comps > 1 do
            local first = comps[1]
            local second = comps[2]
            local gap = second.a - first.b
            local nearEdge = first.a <= startMs + edgeNear
            local separated = gap > gapFactor * math.max(1, first.duration)
            local small = first.mass < massRatio * maxMass
            if nearEdge and separated and small then
                table.remove(comps, 1)
            else
                break
            end
        end
        while #comps > 1 do
            local last = comps[#comps]
            local prev = comps[#comps - 1]
            local gap = last.a - prev.b
            local nearEdge = last.b >= endMs - edgeNear
            local separated = gap > gapFactor * math.max(1, last.duration)
            local small = last.mass < massRatio * maxMass
            if nearEdge and separated and small then
                table.remove(comps, #comps)
            else
                break
            end
        end
        return comps
    end

    local function thresholdValues(values, cfg)
        if cfg.auto_otsu then
            return otsuThreshold(values, cfg.hist_bins)
        end
        local floor = percentile(values, cfg.floor_percentile or 5)
        local peak = percentile(values, cfg.peak_percentile or 95)
        local range = peak - floor
        if range <= 0 then return floor end
        return floor + (cfg.sensitivity_per_mille / 1000.0) * range
    end

    local function detectVoiceWaveform(it, wave, cfg)
        local pointMs = wave.point_ms
        local startMs = it.os
        local endMs = it.oe
        if endMs <= startMs then return nil end

        local outer = cfg.outer_search_ms or 0
        local origin = wave.origin or 0
        local searchStart = math.max(origin, startMs - outer)
        local searchEnd = math.min(origin + wave.n * pointMs, endMs + outer)
        if searchEnd <= searchStart + 10 then return nil end

        local L0 = math.floor((searchStart - origin) / pointMs)
        local R0 = math.floor((searchEnd - origin) / pointMs)
        if R0 > wave.n then R0 = wave.n end
        if L0 < 0 then L0 = 0 end
        local len = R0 - L0
        if len <= 10 then return nil end

        local smoothPoints = math.max(1, math.floor(cfg.smooth_ms / pointMs + 0.5))
        local leftWindow = math.floor((smoothPoints - 1) / 2)
        local rightWindow = (smoothPoints - 1) - leftWindow

        local values = {}
        local maxValue = 0
        for j = 1, len do
            local env = smoothAt(wave, L0 + j, leftWindow, rightWindow)
            if cfg.auto_otsu then
                values[j] = math.log(1 + env)
            else
                values[j] = env
            end
            if values[j] > maxValue then maxValue = values[j] end
        end

        if maxValue <= 0 then return nil end

        local threshold = thresholdValues(values, cfg)
        local mask = {}
        for i = 1, len do mask[i] = values[i] >= threshold end

        local fillGap = math.max(0, math.floor((cfg.fill_gap_ms or 60) / pointMs + 0.5))
        local minIsland = math.max(1, math.floor((cfg.min_island_ms or 60) / pointMs + 0.5))
        morphMask(mask, fillGap, minIsland)

        local comps = buildComponents(mask, values, threshold, L0, pointMs)
        for _, component in ipairs(comps) do component.a, component.b = component.a + origin, component.b + origin end
        if #comps == 0 then return nil end
        comps = removeEdgeSpill(comps, startMs, endMs, cfg)
        if #comps == 0 then return nil end

        local vs = clamp(comps[1].a, searchStart, searchEnd)
        local ve = clamp(comps[#comps].b, searchStart, searchEnd)
        if ve - vs < (cfg.min_voice_ms or 50) then return nil end
        local weak = (vs <= searchStart + 1) or (ve >= searchEnd - 1)
        return { vs = round(vs), ve = round(ve), weak = weak }
    end

    local function keyframeInRange(kfs, lo, hi, target)
        if not kfs or #kfs == 0 or hi < lo then return nil end
        local pos = lowerBound(kfs, lo)
        local best, bestd
        while pos <= #kfs do
            local t = kfs[pos]
            if t > hi then break end
            local d = math.abs(t - target)
            if not bestd or d < bestd then best, bestd = t, d end
            pos = pos + 1
        end
        return best
    end

    local function addFlag(it, flag)
        it.flags = it.flags or {}
        for _, f in ipairs(it.flags) do if f == flag then return end end
        it.flags[#it.flags + 1] = flag
    end

    local function stacked(a, b)
        return overlapLength(a.os, a.oe, b.os, b.oe) > TUNE.stack_eps_ms
    end

    local function planPadding(items, kfs, kfset, cfg, stats)
        stats = stats or {}
        local vis, processed = {}, {}
        for _, it in ipairs(items) do
            if it.spoken then
                vis[#vis + 1] = it
                it.vpos = #vis
                if it.use then processed[#processed + 1] = it end
            end
        end

        local grace = TUNE.frame_grace_ms

        for _, it in ipairs(processed) do
            it.ideal_s = it.vs - cfg.lead_in_ms
            it.ideal_e = it.ve + cfg.lead_out_ms
            it.s, it.e = it.ideal_s, it.ideal_e
            it.s_kf, it.e_kf = false, false
            it.joined_l, it.joined_r = false, false
            local origStartKf = keyframeInRange(kfs, it.os - grace, it.os + grace, it.os)
            local origEndKf = keyframeInRange(kfs, it.oe - grace, it.oe + grace, it.oe)
            local ks = keyframeInRange(kfs, it.vs - cfg.kf_start_range_ms, it.vs, it.vs)
                or keyframeInRange(kfs, it.vs + 1, math.min(it.vs + cfg.kf_back_ms, it.ve - 1), it.vs + 1)
            if not ks and origStartKf
                and origStartKf >= it.vs - cfg.kf_start_range_ms - 2 * grace
                and origStartKf <= it.vs + cfg.kf_back_ms then
                ks = origStartKf
            end
            local elo = math.max(it.ve - cfg.kf_back_ms, it.vs + 1)
            local ke = keyframeInRange(kfs, it.ve, it.ve + cfg.kf_end_range_ms, it.ve)
            if not ke and elo <= it.ve - 1 then
                ke = keyframeInRange(kfs, elo, it.ve - 1, it.ve)
            end
            if not ke and origEndKf
                and origEndKf > it.vs
                and origEndKf <= it.ve + cfg.max_lead_out_ms + 2 * grace then
                ke = origEndKf
            end
            if ks and ke and ke <= ks then
                if ks <= it.vs then ke = nil
                elseif ke >= it.ve then ks = nil
                else ks, ke = nil, nil end
            end
            if ks and ks >= it.left then it.s, it.s_kf = ks, true end
            if ke and ke <= it.right then it.e, it.e_kf = ke, true end
            it.s, it.e = math.max(it.left, it.s), math.min(it.right, it.e)
        end

        local function setBoundary(a, b, t)
            t = round(t)
            a.e, b.s = t, t
            local on = kfset and kfset[t] or false
            a.e_kf, b.s_kf = on, on
            a.joined_r, b.joined_l = true, true
            stats.joins = (stats.joins or 0) + 1
        end

        local function resolvePair(a, b, blocked, origChained)
            if stacked(a, b) then return end
            if b.vs < a.ve then
                if a.e > b.s then addFlag(a, "OVERLAP"); addFlag(b, "OVERLAP") end
                return
            end
            if blocked then
                if a.e > b.s then
                    a.e = clamp(b.s, a.ve, a.e)
                    a.e_kf = kfset and kfset[a.e] or false
                end
                if a.e > b.s then addFlag(a, "OVERLAP"); addFlag(b, "OVERLAP") end
                return
            end
            local vaE, vbS = a.ve, b.vs
            local gap = b.s - a.e
            if gap == 0 then
                a.joined_r, b.joined_l = true, true
                return
            end

            if gap < 0 then
                local boundary
                if a.e_kf and a.e <= vbS + cfg.kf_back_ms then boundary = a.e
                elseif b.s_kf and b.s >= vaE - cfg.kf_back_ms then boundary = b.s
                else
                    local r0 = math.max(vaE - cfg.kf_back_ms, math.min(a.e, b.s))
                    local r1 = math.min(vbS + cfg.kf_back_ms, math.max(a.e, b.s))
                    boundary = keyframeInRange(kfs, r0, r1, clamp(vbS - cfg.lead_in_ms, r0, r1))
                    if not boundary then
                        local cand = vbS - cfg.lead_in_ms
                        if cand - vaE >= TUNE.keep_min_out_ms then
                            boundary = cand
                        else
                            local padding = cfg.lead_out_ms + cfg.lead_in_ms
                            if padding > 0 then
                                boundary = vaE + (vbS - vaE) * cfg.lead_out_ms / padding
                            else
                                boundary = vaE + (vbS - vaE) / 2
                            end
                        end
                        boundary = clamp(boundary, vaE, vbS)
                    end
                end
                setBoundary(a, b, boundary)
                return
            end

            local outRoom = math.max(0, cfg.max_lead_out_ms - (a.e - vaE))
            local inRoom = math.max(0, cfg.max_lead_in_ms - (vbS - b.s))
            local joinable = gap <= outRoom + inRoom
            local flashy = gap <= TUNE.flash_gap_ms
            local wanted = joinable or flashy or origChained
            local graceMs = (flashy or origChained) and TUNE.cap_grace_ms or 0

            local zoneKf
            if b.s - a.e > 2 then
                zoneKf = keyframeInRange(kfs, a.e + 1, b.s - 1, clamp(vbS - cfg.lead_in_ms, a.e + 1, b.s - 1))
            end

            if a.e_kf and b.s_kf then
                if flashy then
                    if b.s - vaE <= cfg.max_lead_out_ms + TUNE.cap_grace_ms then
                        setBoundary(a, b, b.s)
                    elseif vbS - a.e <= cfg.max_lead_in_ms + TUNE.cap_grace_ms then
                        setBoundary(a, b, a.e)
                    end
                end
                return
            end
            if a.e_kf then
                if wanted and not zoneKf and vbS - a.e <= cfg.max_lead_in_ms + graceMs then
                    setBoundary(a, b, a.e)
                end
                return
            end
            if b.s_kf then
                if zoneKf and zoneKf - vaE <= cfg.max_lead_out_ms then
                    a.e = zoneKf
                    a.e_kf = true
                elseif wanted and b.s - vaE <= cfg.max_lead_out_ms + graceMs then
                    setBoundary(a, b, b.s)
                end
                return
            end
            if zoneKf then
                if wanted and zoneKf - vaE <= cfg.max_lead_out_ms + graceMs
                    and vbS - zoneKf <= cfg.max_lead_in_ms + graceMs then
                    setBoundary(a, b, zoneKf)
                end
                return
            end
            if not wanted then return end
            if b.s - vaE <= cfg.max_lead_out_ms + graceMs then
                setBoundary(a, b, b.s)
            elseif joinable then
                setBoundary(a, b, vaE + cfg.max_lead_out_ms)
            elseif flashy then
                setBoundary(a, b, clamp(b.s, vaE, vbS))
            end
        end

        for i = 1, #processed - 1 do
            local a, b = processed[i], processed[i + 1]
            local blocked = a.right <= b.os
            for k = a.vpos + 1, b.vpos - 1 do
                local m = vis[k]
                if not m.use and m.oe > a.ve and m.os < b.vs then blocked = true; break end
            end
            local origGap = b.os - a.oe
            local origChained = origGap <= grace and origGap >= -TUNE.stack_eps_ms
            resolvePair(a, b, blocked, origChained)
        end

        for _, it in ipairs(processed) do
            local p = vis[it.vpos - 1]
            if p and not p.use and not stacked(p, it) and it.s < p.oe then
                it.s = math.min(math.max(it.s, p.oe), it.vs)
                it.s_kf = kfset and kfset[it.s] or false
            end
            local nx = vis[it.vpos + 1]
            if nx and not nx.use and not stacked(it, nx) and it.e > nx.os then
                it.e = math.max(math.min(it.e, nx.os), it.ve)
                it.e_kf = kfset and kfset[it.e] or false
            end
        end

        local futureStarts = {}
        for i = #processed, 1, -1 do
            futureStarts[i] = math.min(processed[i].s, futureStarts[i + 1] or math.huge)
        end
        for i = 1, #processed do
            if Kite.LineOps then Kite.LineOps.checkCancelled() end
            local a = processed[i]
            for j = i + 1, #processed do
                if a.e <= futureStarts[j] then break end
                local b = processed[j]
                if not stacked(a, b) and a.e > b.s then
                    a.e = math.max(b.s, a.ve)
                    a.e_kf = kfset and kfset[a.e] or false
                    if a.e > b.s then addFlag(a, "OVERLAP"); addFlag(b, "OVERLAP") end
                end
            end
        end

        for _, it in ipairs(processed) do
            if not it.e_kf and not it.joined_r then
                local z = keyframeInRange(kfs, it.ve, it.ve + cfg.kf_end_range_ms, it.ve)
                if z and z ~= it.e and z <= it.right then
                    local nx = vis[it.vpos + 1]
                    local lim
                    if nx and not stacked(it, nx) then lim = (nx.use and nx.s) or nx.os end
                    local ok = true
                    if lim then
                        if z > lim then ok = false
                        elseif z < lim and lim - z < TUNE.flash_gap_ms then ok = false end
                    end
                    if ok then it.e = z; it.e_kf = true end
                end
            end
        end

        local needsFloor = false
        for _, it in ipairs(processed) do
            if ((it.chars or 0) > 0 or it.blank) and it.e - it.s < cfg.duration_floor_ms then needsFloor = true; break end
        end
        if needsFloor then
            local starts, byEnd, right, shortRight = {}, {}, {}, {}
            local eps = TUNE.stack_eps_ms
            for i = #vis, 1, -1 do
                local it = vis[i]
                starts[i] = it.os
                local start = it.use and it.s or it.os
                right[i] = math.min(start, right[i + 1] or math.huge)
                shortRight[i] = shortRight[i + 1] or math.huge
                if it.oe - it.os <= eps then
                    shortRight[i] = math.min(start, shortRight[i])
                else
                    byEnd[#byEnd + 1] = it
                end
            end
            table.sort(byEnd, function(a, b) return a.oe < b.oe end)
            local ended, left, shortLeft, allLeft = 1, 0, 0, 0
            for i, it in ipairs(vis) do
                while byEnd[ended] and byEnd[ended].oe <= it.os + eps do
                    local prior = byEnd[ended]
                    left = math.max(left, prior.use and prior.e or prior.oe)
                    ended = ended + 1
                end
                if it.use and ((it.chars or 0) > 0 or it.blank) then
                    local short = cfg.duration_floor_ms - (it.e - it.s)
                    if short > 0 then
                        local tiny = it.oe - it.os <= eps
                        local leftLim = math.max(it.left, tiny and allLeft or math.max(left, shortLeft))
                        local first = tiny and i + 1 or math.max(i + 1, lowerBound(starts, it.oe - eps))
                        local rightLim = math.min(it.right, right[first] or math.huge, shortRight[i + 1] or math.huge)
                        if not it.e_kf then
                            local give = math.min(short, math.max(0, rightLim - it.e))
                            it.e = it.e + give; short = short - give
                        end
                        if short > 0 and not it.s_kf then
                            local give = math.min(short, math.max(0, it.s - leftLim))
                            it.s = it.s - give
                        end
                    end
                end
                local finish = it.use and it.e or it.oe
                allLeft = math.max(allLeft, finish)
                if it.oe - it.os <= eps then shortLeft = math.max(shortLeft, finish) end
            end
        end

        for i = 1, #vis - 1 do
            local a, b = vis[i], vis[i + 1]
            if (a.use or b.use) and b.os >= a.oe - TUNE.stack_eps_ms then
                local ae = a.use and a.e or a.oe
                local bs = b.use and b.s or b.os
                if ae > bs then
                    if a.use then
                        a.e = math.max(bs, a.ve)
                        a.e_kf = kfset and kfset[a.e] or false
                        ae = a.e
                    end
                    if ae > bs and b.use then
                        b.s = math.min(ae, b.vs)
                        b.s_kf = kfset and kfset[b.s] or false
                        bs = b.s
                    end
                    if ae > bs then addFlag(a, "OVERLAP"); addFlag(b, "OVERLAP") end
                end
            end
        end

        return processed
    end

    local function addCpsFlags(items, cfg)
        for _, it in ipairs(items) do
            if it.use and it.chars > 0 and it.e and it.s and it.e > it.s then
                local cps = it.chars * 1000 / (it.e - it.s)
                if cps > cfg.cps_flag then
                    addFlag(it, string.format("CPS %d", round(cps)))
                end
            end
        end
    end

    local function cleanMarks(effect)
        local s = trim(effect)
        s = s:gsub("%s*%[TM%-[^%]]*%]", "")
        return trim(s)
    end

    local function collectAutoTimingItems(subs, sel, cfg)
        local items, selected = {}, {}
        for _, idx in ipairs(sel or {}) do
            selected[idx] = true
            local line = subs[idx]
            if line and line.class == "dialogue" and not line.comment then
                local osMs = tonumber(line.start_time) or 0
                local oeMs = tonumber(line.end_time) or 0
                local oldMarks = {}
                for m in tostring(line.effect or ""):gmatch("%[TM%-([^%]%s]+)") do
                    oldMarks[m] = true
                end
                items[#items + 1] = {
                    idx = idx, line = line, os = osMs, oe = oeMs,
                    spoken = oeMs > osMs and isSpoken(line, cfg),
                    chars = readableCharacters(line.text),
                    blank = trim(line.text) == "",
                    old_marks = oldMarks,
                    flags = {},
                }
            end
        end
        local starts, ends = {}, {}
        local guard = {skip_signs=cfg.skip_signs, style_filter="All"}
        for idx = 1, #subs do
            if idx % 256 == 0 then Kite.LineOps.checkCancelled() end
            if not selected[idx] then
                local line = subs[idx]
                if line.class == "dialogue" and line.end_time > line.start_time and isSpoken(line, guard) then
                    starts[#starts + 1], ends[#ends + 1] = line.start_time, line.end_time
                end
            end
        end
        table.sort(starts)
        table.sort(ends)
        for _, it in ipairs(items) do
            it.left = ends[lowerBound(ends, it.os + 1) - 1] or 0
            it.right = starts[lowerBound(starts, it.oe)] or math.huge
        end
        table.sort(items, function(a, b)
            if a.os == b.os then return a.idx < b.idx end
            return a.os < b.os
        end)
        return items
    end

    local function dialogueOrdinals(subs)
        local ord, n = {}, 0
        for i = 1, #subs do
            if subs[i].class == "dialogue" then
                n = n + 1
                ord[i] = n
            end
        end
        return ord
    end

    local function applyAutoTimingItems(subs, items)
        local flagged = {}
        for i, it in ipairs(items) do
            if it.spoken then
                local line = it.line
                if it.use then line.start_time, line.end_time = it.s, it.e end
                local eff = cleanMarks(line.effect)
                if #it.flags > 0 then
                    local tags = {}
                    for _, fl in ipairs(it.flags) do tags[#tags + 1] = "[TM-" .. fl .. "]" end
                    eff = (eff == "" and "" or eff .. " ") .. table.concat(tags, " ")
                    flagged[#flagged + 1] = it
                end
                line.effect = eff
                subs[it.idx] = line
            end
            if i % 128 == 0 or i == #items then reportRows("Applying timing changes", i, #items) end
        end
        return flagged
    end

    local function runAutoTimingPipeline(subs, sel, cfg, mode, detect, kfs, kfset, preview)
        local items = collectAutoTimingItems(subs, sel, cfg)
        if #items == 0 then return nil, "no_lines" end

        local stats = { matched = 0, spoken = 0, used = 0 }
        reportRows("Checking voice activity", 0, #items)
        for k, it in ipairs(items) do
            if it.spoken then
                stats.spoken = stats.spoken + 1
                if mode == 2 then
                    if it.old_marks["NOVOICE"] then
                        addFlag(it, "NOVOICE")
                    else
                        it.vs, it.ve = it.os, it.oe
                        it.use = true
                        if it.old_marks["WEAK"] then addFlag(it, "WEAK") end
                    end
                else
                    local v = detect(it)
                    if v and v.ve > it.left and v.vs < it.right then
                        it.vs, it.ve = math.max(v.vs, it.left), math.min(v.ve, it.right)
                        it.use = true
                        if v.weak then addFlag(it, "WEAK") end
                        stats.matched = stats.matched + 1
                    else
                        addFlag(it, "NOVOICE")
                    end
                end
                if it.use then stats.used = stats.used + 1 end
            end
            if it.spoken or k % 128 == 0 or k == #items then reportRows("Checking voice activity", k, #items) end
        end

        if stats.spoken == 0 then return nil, "no_lines" end
        if mode ~= 2 and stats.matched == 0 then return nil, "no_voice" end

        progress("Planning timing...", 0)
        if mode == 1 then
            local prev
            for _, it in ipairs(items) do
                if it.use then
                    it.s, it.e = it.vs, it.ve
                    if prev and not stacked(prev, it) and it.s < prev.e then
                        addFlag(prev, "OVERLAP"); addFlag(it, "OVERLAP")
                    end
                    prev = it
                end
            end
        else
            planPadding(items, kfs, kfset, cfg, stats)
        end
        for _, it in ipairs(items) do
            if it.use then
                it.s = math.max(math.ceil(it.left / 10), round(it.s / 10)) * 10
                it.e = math.min(math.floor(it.right / 10), round(it.e / 10)) * 10
                if it.e - it.s < TUNE.min_event_ms then it.s, it.e = it.os, it.oe end
                if mode ~= 1 and it.e - it.s < cfg.duration_floor_ms then addFlag(it, "SHORT") end
                if kfset[it.s] then stats.snaps = (stats.snaps or 0) + 1 end
                if kfset[it.e] then stats.snaps = (stats.snaps or 0) + 1 end
            end
        end
        addCpsFlags(items, cfg)

        if preview then return {items=items, stats=stats, ordinals=dialogueOrdinals(subs)} end
        reportRows("Applying timing changes", 0, #items)
        local ordinals = dialogueOrdinals(subs)
        local flagged
        if Kite.LineOps and Kite.LineOps.transaction then
            Kite.LineOps.transaction(subs, function() flagged = applyAutoTimingItems(subs, items) end)
        else
            flagged = applyAutoTimingItems(subs, items)
        end
        progress(nil, 100)
        return { items = items, flagged = flagged, stats = stats, ordinals = ordinals }
    end

    local VT = {
        GUI_BOUNDS = guiBounds,
        normalize_cfg = normalizeAutoTimingConfig,
        style_ok = styleMatches,
        get_cfg = getAutoTimingConfig,
        save_cfg = saveAutoTimingConfig,
        parse_waveform_json = parseWaveformJson,
        detect_voice_waveform = detectVoiceWaveform,
        run_pipeline = runAutoTimingPipeline,
        apply = applyAutoTimingItems,
        collect = collectAutoTimingItems,
    }

    VTMOD = VT
    M.engine = VT

    return VTMOD
    end

    local atModeSet = {["Full Timing"]=true, ["Raw Timing"]=true, ["Post-Timing"]=true}
    local dataKeys = {"sil30","sil40","sil50","vad","flux","env"}

    local function atKeyframesMs(reply)
        local frames, times, seen = {}, {}, {}
        if reply.keys == "Aegisub" then
            frames = getKeyframes() or {}
        else
            local f = assert(io.open(reply.log, "rb"))
            local header = (f:read("*l") or ""):gsub("^\239\187\191", "")
            local fps = tonumber((f:read("*l") or ""):match("^fps%s+([%d.]+)%s*$") or "")
            if not header:match("^# keyframe format v1%s*$") or not fps or fps == math.huge then
                f:close()
                error("Expected an Aegisub keyframe format v1 log.", 0)
            end
            for row in f:lines() do
                if row:find("%S") then
                    local frame = tonumber(row:match("^%s*(%d+)%s*$") or "")
                    if not frame or frame > 2147483647 then
                        f:close()
                        error("Invalid frame number in keyframe log.", 0)
                    end
                    frames[#frames+1] = frame
                end
            end
            f:close()
            table.sort(frames)
        end
        assert(#frames > 0, "The selected keyframe source is empty.")
        for _, frame in ipairs(frames) do
            local ms = frameToMs(frame)
            if frame == 0 and ms then ms = 0 end
            if not ms or ms < 0 then error("Cannot map frame " .. frame .. ". Check the video and timecodes.", 0) end
            if reply.keys == "Import log" and type(reply.video_ms) == "number" and ms >= reply.video_ms then
                error("The log extends beyond the loaded video. Check the episode and timecodes.", 0)
            end
            local t = math.floor(ms / 10 + 0.5) * 10
            if msToFrame(t) ~= frame then
                if msToFrame(t + 10) == frame then t = t + 10
                elseif t >= 10 and msToFrame(t - 10) == frame then t = t - 10
                else error("Frame " .. frame .. " cannot be represented in ASS centiseconds.", 0) end
            end
            if not seen[t] then seen[t] = true; times[#times+1] = t end
        end
        return times, seen
    end

    local function atWaveEnvelope(wave)
        local pm = wave.point_ms
        local step = math.max(1, math.floor(10 / pm + 0.5))
        local ts, vs = {}, {}
        local i = 1
        while i <= wave.n do
            local lo = math.max(1, i - step)
            local hi = math.min(wave.n, i + step)
            ts[#ts + 1] = (wave.origin or 0) + (i - 1) * pm
            local amplitude = (wave.prefix[hi] - wave.prefix[lo - 1]) / (hi - lo + 1)
            vs[#vs + 1] = 20 * math.log(math.max(amplitude / 32768, 1e-6)) / math.log(10)
            i = i + step
        end
        return { t = ts, v = vs }
    end

    local function atMakeBusyDetect(cfg, wave, kfs, busyPaths)
        local paths = {}
        for _, k in ipairs(dataKeys) do paths[k] = busyPaths[k] or "" end
        if wave then
            paths.waveOrigin, paths.waveDuration = wave.origin, wave.duration
            if paths.env == "" then paths.waveEnv = atWaveEnvelope(wave) end
        end
        local sig = Timing.buildSignals(paths)
        if #sig.sources == 0 and not sig.env then return nil end
        return function(it)
            local v = Timing.detectVoice({ os = it.os, oe = it.oe }, sig, cfg, kfs, false)
            if not v then v = Timing.detectVoice({ os = it.os, oe = it.oe }, sig, cfg, kfs, true) end
            return v
        end
    end

    local function plan(subs, sel, reply)
        local VT = getVT()
        local cfg = VT.normalize_cfg(reply.config)
        local mode = assert(({["Raw Timing"]=1, ["Post-Timing"]=2, ["Full Timing"]=3})[reply.mode])
        local keys, set = {}, {}
        if mode ~= 1 then keys, set = atKeyframesMs(reply) end
        local wave, detect
        if mode ~= 2 then
            local paths = reply.paths
            if paths.wave then wave = VT.parse_waveform_json(paths.wave) end
            if reply.detector == "Busy" then
                detect = assert(atMakeBusyDetect(cfg, wave, keys, paths), "Busy needs usable signals or a waveform.")
            else
                assert(wave, "Lazy needs a Wave2json waveform.")
                detect = function(it) return VT.detect_voice_waveform(it, wave, cfg) end
            end
        end
        local res, why = VT.run_pipeline(subs, sel, cfg, mode, detect, keys, set, true)
        if not res then
            if why == "no_lines" then return nil, "No eligible dialogue. Check the selection, styles, signs and line durations." end
            if wave then
                local range = string.format("Waveform range %.2f–%.2f s.", wave.origin/1000, (wave.origin+wave.duration)/1000)
                local covered, audible = false, false
                for _, it in ipairs(VT.collect(subs,sel,cfg)) do
                    if it.spoken then
                        local a = math.max(0, math.floor((it.os - cfg.outer_search_ms - wave.origin)/wave.point_ms))
                        local b = math.min(wave.n, math.ceil((it.oe + cfg.outer_search_ms - wave.origin)/wave.point_ms))
                        if b > a then
                            covered = true
                            audible = audible or wave.prefix[b] > wave.prefix[a]
                        end
                    end
                end
                if not covered then return nil, range .. "\nNo eligible line overlaps this waveform." end
                if not audible then return nil, range .. "\nThe waveform is silent in the selected intervals." end
                return nil, range .. "\nAudio is present, but no voice boundary matched. Check the track, search window and minimum island."
            end
            return nil, "No voice matched the selected intervals. Check the signal files and audio track."
        end
        local s = res.stats
        local rows = {reply.mode .. (mode ~= 2 and (" · " .. reply.detector .. " · " .. (reply.audio_label or "Imported signals")) or "")}
        if mode ~= 1 then
            local source = reply.keys == "Import log" and reply.log:match("[^\\/]+$") or reply.keys
            rows[#rows+1] = string.format("%s · %d keyframes · %d aligned boundaries", source, #keys, s.snaps or 0)
        end
        local changed, flagged = 0, 0
        for _, it in ipairs(res.items) do
            if it.spoken then
                if #it.flags > 0 then flagged = flagged + 1 end
                if it.use and (it.os ~= it.s or it.oe ~= it.e) then changed = changed + 1 end
                if cfg.show_stats or #it.flags > 0 then
                    local marks = {}
                    if it.use and set[it.s] then marks[#marks+1] = "IN #" .. msToFrame(it.s) end
                    if it.use and set[it.e] then marks[#marks+1] = "OUT #" .. msToFrame(it.e) end
                    rows[#rows+1] = string.format("#%d    %d–%d   →   %d–%d ms    %s    %s",
                        res.ordinals[it.idx], it.os, it.oe, it.s or it.os, it.e or it.oe,
                        table.concat(marks, "  "), table.concat(it.flags,", "))
                end
            end
        end
        table.insert(rows, mode == 1 and 2 or 3, string.format(
            "%d eligible · %d timed · %d changed · %d flagged · %d skipped\n", s.spoken, s.used, changed, flagged, #sel-s.spoken))
        return res, table.concat(rows,"\n")
    end

    function M.setup(subs, sel, media)
        resolveConfig()
        local VT = getVT()
        local props = aegisub.project_properties and aegisub.project_properties() or {}
        return {
            mode=atModeSet[currentConfig.lazyt_mode] and currentConfig.lazyt_mode or "Full Timing",
            detector=currentConfig.at_detector=="Busy" and "Busy" or "Lazy",
            config=VT.get_cfg(), defaults=VT.normalize_cfg({}), styles=collectStyles(subs,sel), selected=#sel,
            audio=media.audio, video=media.video, vocals=media.vocals, ffmpeg=media.ffmpeg, home=media.home,
            device=media.device, separator=media.separator, model_dir=media.model_dir,
            suffix=currentConfig.keyframe_suffix, profile="Fast",
            count=#(getKeyframes() or {}), mapped=frameToMs(0)~=nil and msToFrame(0)~=nil,
            active_log=props.keyframes_file~="" and props.keyframes_file or nil,
        }
    end
    M.plan, M.keyframes = plan, atKeyframesMs
    function M.apply(subs, result)
        getVT().apply(subs, result.items)
    end
    function M.remember(reply)
        resolveConfig()
        currentConfig.lazyt_mode = atModeSet[reply.mode] and reply.mode or currentConfig.lazyt_mode
        currentConfig.at_detector = (reply.detector == "Busy" or reply.detector == "Lazy") and reply.detector or currentConfig.at_detector
        return getVT().save_cfg(reply.config)
    end
    function M.loud(defaults)
        if not defaults then resolveConfig() end
        local source = defaults and defaultConfig or currentConfig
        local loud = {}
        for _, key in ipairs(loudKeys) do loud[key] = source[key] end
        return loud
    end
    function M.saveLoud(loud)
        resolveConfig()
        for _, key in ipairs(loudKeys) do
            if type(loud[key]) == type(defaultConfig[key]) then currentConfig[key] = loud[key] end
        end
        return saveConfig()
    end
    end

    function M.keyframeSuffix() resolveConfig(); return currentConfig.keyframe_suffix end
    return M
    end

    local Manager = Automatons
    local Timing = createTiming()
    local Bridge, Core = require("kite.PyBridge"), require("kite.Core")
    local ops, notify = Core.LineOps, require("kite.UI").message
    local MARKER, FRAMES = "[SCREAM]", {0, 1, 2, 24, 1000, 10000, 100000}
    local FIELDS = {"layer","start_time","end_time","margin_l","margin_r","margin_t","margin_b","style","actor","effect","text"}
    local CONTEXT = {{"script","active script"},{"audio","audio file"},{"vocals","vocals file"},{"video","video file"},
        {"timecodes","timecodes file"},{"keyframes","keyframes file"},{"frames","frame timing"},{"keyframe_list","loaded keyframes"}}
    local TITLES = {timing="Timing", loud="Detect loud lines", tools="Tools"}

    local function enc(value)
        local text = tostring(value == nil and "" or value)
        return #text .. ":" .. text
    end

    local function fingerprint(line)
        if type(line) ~= "table" then return "?" end
        if line.class ~= "dialogue" then return "N" .. enc(line.class) .. enc(line.raw) end
        local parts, keys = {"D", enc(line.comment == true)}, {}
        for _, key in ipairs(FIELDS) do parts[#parts+1] = enc(line[key]) end
        for key in pairs(line.extra or {}) do keys[#keys+1] = tostring(key) end
        table.sort(keys)
        for _, key in ipairs(keys) do parts[#parts+1] = enc(key) .. enc(line.extra[key]) end
        return table.concat(parts)
    end

    local function stamp(path)
        if type(path) ~= "string" or path == "" then return "" end
        return path .. "|" .. (Manager.native().stamp(path) or "missing")
    end

    local function resolveMedia(exe)
        local cfg = Manager.config()
        local source = Bridge.Media.projectPath("audio", {fallbackVideo=true})
        if source and not Bridge.fileExists(source) then source = nil end
        local stem, vocals = source and source:match("^(.*)%.[^%.\\/]+$"), nil
        for _, ext in ipairs({"opus","flac","wav"}) do
            local candidate = stem and stem .. " - Vocals." .. ext
            if candidate and Bridge.fileExists(candidate) then vocals = candidate; break end
        end
        local resources = Bridge.parentPath(Bridge.parentPath(exe))
        return {audio=source, vocals=vocals, video=Bridge.Media.projectPath("video"), home=cfg.home,
            ffmpeg=(Manager.tool("ffmpeg")), device=cfg.device, separator=cfg.separator, model_dir=cfg.separator_models,
            vad=Bridge.fileExists(Bridge.joinPath(resources, "models/silero_vad.onnx")) or Bridge.fileExists(Bridge.joinPath(cfg.home, "models/silero_vad.onnx"))}
    end

    local function context(media)
        local props = aegisub.project_properties and aegisub.project_properties() or {}
        local frames = {}
        for i, frame in ipairs(FRAMES) do
            local ok, ms = pcall(aegisub.ms_from_frame, frame)
            frames[i] = ok and tostring(ms) or "-"
        end
        local ok, keys = pcall(aegisub.keyframes)
        return {script=ops.subtitlePath() or "", audio=stamp(media.audio), vocals=stamp(media.vocals), video=stamp(media.video),
            timecodes=stamp(props.timecodes_file), keyframes=stamp(props.keyframes_file), frames=table.concat(frames, ","),
            keyframe_list=ok and type(keys) == "table" and table.concat(keys, ",") or ""}
    end

    local function firstDialogue(subs)
        for i = 1, #subs do if subs[i].class == "dialogue" then return i end end
        return 1
    end

    local function timed(line)
        return line.class == "dialogue" and not line.comment and line.end_time > math.max(0, line.start_time)
    end

    local function span(index, line)
        return {id=index, start_ms=math.max(0, line.start_time), end_ms=line.end_time}
    end

    local function capture(subs, sel, media, exe, everyLine)
        local seen, indices = {}, {}
        for _, index in ipairs(sel or {}) do
            if not seen[index] then seen[index] = true; indices[#indices+1] = index end
        end
        table.sort(indices)
        local snap = {exe=exe, rows=#subs, sel=indices, ctx=context(media), fps={},
            lines=setmetatable({}, {__jsontype="array"})}
        for _, index in ipairs(indices) do
            local line = subs[index]
            snap.fps[index] = fingerprint(line)
            if timed(line) then snap.lines[#snap.lines+1] = span(index, line) end
        end
        if everyLine then
            snap.dialogue = setmetatable({}, {__jsontype="array"})
            for i = 1, #subs do
                local line = subs[i]
                if timed(line) then
                    snap.dialogue[#snap.dialogue+1] = span(i, line)
                    snap.fps[i] = fingerprint(line)
                end
                if i % 512 == 0 or i == #subs then reportRows("Reading subtitle rows", i, #subs) end
            end
        end
        return snap
    end

    local function validate(subs, snap)
        local now, problems = context(resolveMedia(snap.exe)), {}
        if snap.ctx.vocals == "" then now.vocals = "" end
        for _, item in ipairs(CONTEXT) do
            if now[item[1]] ~= snap.ctx[item[1]] then problems[#problems+1] = "The " .. item[2] .. " changed." end
        end
        if #subs ~= snap.rows then
            problems[#problems+1] = ("Rows were added or removed (%d → %d)."):format(snap.rows, #subs)
        else
            local check, changed, first = {}, {}, firstDialogue(subs)
            for index in pairs(snap.fps) do check[#check+1] = index end
            table.sort(check)
            for _, index in ipairs(check) do
                if fingerprint(subs[index]) ~= snap.fps[index] then
                    changed[#changed+1] = index >= first and ("#" .. (index - first + 1)) or ("header row " .. index)
                    if #changed == 12 then changed[#changed+1] = "…"; break end
                end
            end
            if #changed > 0 then problems[#problems+1] = "Lines changed: " .. table.concat(changed, ", ") .. "." end
            if snap.dialogue then
                local count = 0
                for i = 1, #subs do
                    local line = subs[i]
                    if timed(line) then
                        count = count + 1
                        local want = snap.dialogue[count]
                        if not (want and want.id == i and want.start_ms == math.max(0, line.start_time) and want.end_ms == line.end_time) then
                            problems[#problems+1] = "The order or timing of All dialogue changed."
                            break
                        end
                    end
                end
                if count ~= #snap.dialogue then problems[#problems+1] = ("All dialogue count changed (%d → %d)."):format(#snap.dialogue, count) end
            end
        end
        if #problems == 0 then return true end
        return false, "The script changed while the review was open. Nothing was changed.\n\n" .. table.concat(problems, "\n")
    end

    local function commit(subs, snap, label, write)
        local valid, why = validate(subs, snap)
        if not valid then error(why, 0) end
        ops.transaction(subs, label, write)
    end

    local function review(exe, view, summary, ready, scope)
        local decision = Manager.nativeCall(exe, {"timing"}, {automatic=true, audio_view=view, summary=summary, ready=ready == true, scope=scope})
        if type(decision) ~= "table" then return nil end
        if decision.apply == true and decision.back ~= true and ready == true then return "apply" end
        if decision.back == true and decision.apply ~= true then return "back" end
        return nil
    end

    local function loudPlan(subs, snap, reply)
        if reply.scope ~= "All dialogue" and reply.scope ~= "Selected lines" then error("Detect loud lines returned an unknown scope.", 0) end
        local scope = reply.scope == "All dialogue" and snap.dialogue or snap.lines
        local cfg, scores, byId, inScope = reply.loud, reply.scores, {}, {}
        if type(cfg) ~= "table" or type(scores) ~= "table" then error("Loud dialogue returned no scores.", 0) end
        for _, key in ipairs({"scream_avg_db","scream_sample_db","scream_loud_ratio","scream_min_samples","scream_robust_z"}) do
            if type(cfg[key]) ~= "number" then error("Loud dialogue returned invalid settings.", 0) end
        end
        for _, span in ipairs(scope) do inScope[span.id] = true end
        for _, score in ipairs(scores) do
            local id = tonumber(score.id)
            if not (id and inScope[id] and not byId[id] and type(score.hit) == "boolean"
                and (not score.hit or type(score.db) == "number")) then
                error("Loud dialogue returned an invalid, duplicate or out-of-scope score.", 0)
            end
            byId[id] = score
        end
        if #scores ~= #scope then error("Loud dialogue returned incomplete scores.", 0) end
        local changes, rows, marked, first = {}, {}, 0, firstDialogue(subs)
        for _, span in ipairs(scope) do
            local score, line = byId[span.id], subs[span.id]
            local before = tostring(line.effect or "")
            local loud = score.hit
            local after = (loud or (cfg.scream_clean_previous and type(score.db) == "number" and before:find(MARKER, 1, true))) and Core.trim((before:gsub("%s*%[SCREAM%]", ""))) or before
            if loud then
                marked = marked + 1
                after = after == "" and MARKER or after .. " " .. MARKER
            end
            if after ~= before then
                changes[#changes+1] = {index=span.id, effect=after}
                rows[#rows+1] = ("#%d    %d–%d ms    %s"):format(span.id - first + 1, span.start_ms, span.end_ms, loud
                    and ("%.1f dB   →   %s"):format(score.db, MARKER)
                    or "previous " .. MARKER .. " removed")
            end
        end
        local summary = ("Loud dialogue · %s\n%d marked · %d scanned · %d Effect changes\nOnly Effect changes. Times stay as they are.\n\n%s"):format(
            tostring(reply.scope), marked, #scope, #changes, #rows > 0 and table.concat(rows, "\n") or "No Effect changes.")
        return {summary=summary, ready=#changes > 0, apply=function()
            commit(subs, snap, "Audio - Detect loud lines", function()
                for _, change in ipairs(changes) do
                    local line = subs[change.index]
                    line.effect = change.effect
                    subs[change.index] = line
                end
            end)
            return Timing.saveLoud(cfg)
        end}
    end

    local function manual(subs, snap, reply, frames)
        local lines, original = {}, {}
        for _, index in ipairs(snap.sel) do
            local line = subs[index]
            if line.class=="dialogue" and not line.comment and not ops.hasDrawing(line.text) and line.end_time>line.start_time then
                local text = line.text:gsub("{[^}]*}", ""):gsub("\\[Nnh]", " ")
                local _, count = text:gsub("[^%s\128-\191]", "")
                lines[#lines+1] = {id=index, start_ms=line.start_time, end_ms=line.end_time, text=text, chars=count}
                original[index] = line
            end
        end
        if #lines == 0 then return review(snap.exe, "timing", "Select dialogue with a positive duration.", false) end
        local media = resolveMedia(snap.exe)
        local edit = Manager.nativeCall(snap.exe, {"timing"}, {audio=media.audio, stream=reply.track, home=media.vad and media.home or nil,
            ffmpeg=media.ffmpeg, vocals=reply.vocals and media.vocals or nil, lines=lines, keyframes=frames})
        if type(edit) ~= "table" then return nil end
        if edit.action == "advanced" then return "back" end
        if type(edit.lines) ~= "table" or #edit.lines ~= #lines then error("Timing returned an incomplete selection. Nothing was changed.", 0) end
        local seen, changes = {}, {}
        for _, entry in ipairs(edit.lines) do
            local id, a, b = tonumber(entry.id), tonumber(entry.start_ms), tonumber(entry.end_ms)
            local line = id and original[id]
            if not (line and not seen[id] and a and b and a >= 0 and b > a and a == math.floor(a) and b == math.floor(b)) then
                error("Timing returned an invalid interval. Nothing was changed.", 0)
            end
            seen[id] = true
            if a ~= line.start_time or b ~= line.end_time then changes[#changes+1] = {index=id, start=a, finish=b} end
        end
        if #changes == 0 then return nil end
        commit(subs, snap, "Audio - Timing", function()
            reportRows("Applying timing changes", 0, #changes)
            for i, change in ipairs(changes) do
                local line = subs[change.index]
                line.start_time, line.end_time = change.start, change.finish
                subs[change.index] = line
                if i % 128 == 0 or i == #changes then reportRows("Applying timing changes", i, #changes) end
            end
        end)
        return nil
    end

    local function toolLines(subs, sel)
        local seen, lines = {}, setmetatable({}, {__jsontype="array"})
        for _, index in ipairs(sel or {}) do
            local line = subs[index]
            if not seen[index] and timed(line) then
                seen[index] = true
                lines[#lines+1] = span(index, line)
            end
        end
        table.sort(lines, function(a, b) return a.id < b.id end)
        return lines
    end

    local function openTools(exe, media, lines)
        local reply = Manager.nativeCall(exe, {"timing"}, {automatic=true, audio_view="tools", lines=lines,
            audio=media.audio, vocals=media.vocals, video=media.video, ffmpeg=media.ffmpeg, home=media.home,
            device=media.device, separator=media.separator, model_dir=media.model_dir,
            suffix=Timing.keyframeSuffix(), profile="Fast", format="Opus", overwrite=false})
        if reply ~= nil and (type(reply) ~= "table" or reply.background ~= true) then
            error("Tools did not open in the background.", 0)
        end
    end

    local function step(subs, snap, view, reply)
        if type(reply.error) == "string" then return {summary=reply.error, ready=false} end
        if view == "loud" then
            if reply.action ~= "loud" then error("Detect loud lines returned an unexpected result.", 0) end
            return loudPlan(subs, snap, reply)
        end
        if reply.action == "manual" then return {manual=true, frames=reply.keys and Timing.keyframes(reply) or nil} end
        if reply.action ~= nil then error("Unsupported timing result: " .. tostring(reply.action), 0) end
        local result, summary = Timing.plan(subs, snap.sel, reply)
        return {summary=summary, ready=result ~= nil, apply=function()
            commit(subs, snap, "Audio - Timing", function()
                Timing.apply(subs, result)
            end)
            return Timing.remember(reply)
        end}
    end

    local function session(subs, selection, exe, view)
        local media = resolveMedia(exe)
        if view == "tools" then return openTools(exe, media, toolLines(subs, selection)) end
        local snap = capture(subs, selection, media, exe, view == "loud")
        local setup = view == "loud"
            and {loud=Timing.loud(), loud_defaults=Timing.loud(true), scope="Selected lines", selected=#snap.sel, audio=media.audio, vocals=media.vocals,
                ffmpeg=media.ffmpeg, home=media.home}
            or Timing.setup(subs, snap.sel, media)
        while true do
            setup.automatic, setup.audio_view = true, view
            setup.lines, setup.dialogue = snap.lines, snap.dialogue
            local function call()
                local reply = Manager.nativeCall(exe, {"timing"}, setup)
                if type(reply) ~= "table" then return nil end
                local ok, plan = pcall(step, subs, snap, view, reply)
                return reply, ok and plan or {summary=tostring(plan), ready=false}
            end
            local reply, plan
            if view == "timing" then
                local root = assert(Bridge.tempRoot())
                assert(Bridge.ensureDir(root))
                reply, plan = Manager.native().withWorkDir(root, function(work)
                    setup.temp = work
                    return call()
                end)
            else
                reply, plan = call()
            end
            if not reply then return end
            if type(reply.setup) == "table" then setup = reply.setup end
            local choice
            if plan.manual then
                choice = manual(subs, snap, reply, plan.frames)
            else
                choice = review(exe, view, plan.summary, plan.ready, reply.scope)
                if choice == "apply" then
                    local saved, reason = plan.apply()
                    if not saved then notify("The changes were applied, but the settings could not be saved:\n" .. tostring(reason)) end
                    return
                end
            end
            if choice ~= "back" then return end
        end
    end

    local function entry(view)
        return function(subs, selection, active)
            local exe = Manager.nativeBinary("chrono_audio")
            if not exe then notify(Manager.missing("chrono_audio")); return selection, active end
            local ok, why = pcall(session, subs, selection, exe, view)
            if not ok then
                notify(TITLES[view] .. " stopped. Nothing was changed.\n\n" .. tostring(why))
                aegisub.cancel()
            end
            return selection, active
        end
    end

    Manager.register("chrono_audio", {
        {"Timing","Generate or correct the selected line times, review and apply.",entry("timing")},
        {"Tools","Export waveform, vocals, signals, keyframes or all files.",entry("tools")},
        {"Detect loud lines","Flag loud dialogue in Effect, review and apply.",entry("loud")},
    })
end

local function registerAutoMuxing()
    local Bridge, UI = require("kite.PyBridge"), require("kite.UI")
    local settings = UI.settings("kite.AutoMuxing", "1.0.0", {release={group=""}})
    local styleFormat = "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"
    local eventFormat = "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"

    local function snapshot(subs, path)
        local info, styles, events = {"[Script Info]"}, {"[V4+ Styles]", styleFormat}, {"[Events]", eventFormat}
        local credit, language = "", ""
        local total = #subs
        reportRows("Reading subtitle rows for muxing", 0, total)
        for i = 1, total do
            local line = subs[i]
            if line.class == "info" then
                info[#info+1] = line.raw
                local key = line.key:lower()
                if key == "original script" then credit = line.value end
                if key == "language" then language = line.value end
            elseif line.class == "style" then
                styles[#styles+1] = line.raw
            elseif line.class == "dialogue" then
                events[#events+1] = line.raw
            end
            if i % 128 == 0 or i == total then reportRows("Reading subtitle rows for muxing", i, total) end
        end
        local data = table.concat(info, "\n") .. "\n\n" .. table.concat(styles, "\n") .. "\n\n" .. table.concat(events, "\n") .. "\n"
        assert(Bridge.writeFile(path, data))
        return credit, language
    end

    local function compose(subs, selection, tagged)
        local exe = Automatons.nativeBinary("auto_muxing")
        if not exe then error(Automatons.missing("auto_muxing"), 0) end
        local video = Bridge.Media.projectPath("video") or ""
        local audio = Bridge.Media.projectPath("audio", {fallbackVideo=false}) or video
        local paths, err = Bridge.tempPaths("muxing", {ass=".ass"})
        if not paths then error(err, 0) end
        local ok, result = pcall(function()
            local credit, language = snapshot(subs, paths.ass)
            local sourcePath = require("kite.Core").LineOps.subtitlePath()
            if sourcePath and not Bridge.fileExists(sourcePath) then sourcePath = nil end
            return Automatons.nativeCall(exe, {"muxing"}, {
                video=video, audio=audio, snapshot=paths.ass, script_path=sourcePath,
                script_name=aegisub.file_name and aegisub.file_name() or "",
                tagged=tagged, credit=credit, sub_lang=language,
                last_group=settings:values("release").group or ""
            })
        end)
        Bridge.cleanup(paths)
        if not ok then error(result, 0) end
        if result and result.group then
            settings:update("release", {group=result.group})
            local saved, reason = settings:write()
            if not saved then aegisub.log("Could not save the release group: %s\n", tostring(reason)) end
        end
        return selection
    end

    Automatons.register("auto_muxing", {
        {"Open", "Select Matroska tracks, chapters and fonts for the current ASS.", function(s, sel) return compose(s, sel, false) end, backend=false},
        {"Tagged release", "Mux the current subtitles with a group tag and checksum.", function(s, sel) return compose(s, sel, true) end, backend=false},
    })
end

registerAutoMuxing()
Automatons.register("warp", Automatons.warp)
registerAutoBlur()
registerAutoMotion()
registerAutoMask()
registerAutoDrawing()
registerAutoTiming()

local function register(path, description, process)
    aegisub.register_macro(script_name .. "/" .. path,description,function(subs,selection,active)
        process()
        return selection,active
    end)
end

register("Manage","Install, check and configure Hephaestus.",Automatons.open)

require("kite.UI").publishActions("cache")

end
initializeScript()
