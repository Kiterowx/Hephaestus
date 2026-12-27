local Bridge, Json = require("kite.PyBridge"), require("l0.dkjson")
local M = {root="Hephaestus", catalog={
    {id="autoblur",name="Blur"},
    {id="auto_muxing",name="Muxing"},
    {id="warp",name="Warp"},
    {id="automotion",name="Motion"},
    {id="automask",name="Mask"},
    {id="png2ass",name="Drawing"},
    {id="chrono_audio",name="Audio",module="timing"},
}}
local function entry(id)
    for _, item in ipairs(M.catalog) do if item.id == id then return item end end
    error("Unknown automaton: " .. tostring(id), 0)
end

local function nativeApi()
    local ok, native = pcall(M.native)
    return ok and native or nil
end

local function exists(path)
    local native = nativeApi()
    if native then return native.fileExists(path) end
    return Bridge.fileExists(path)
end

local function readJson(path)
    local value = Bridge.readFile(path)
    if not value then
        local native = nativeApi()
        value = native and native.readFile(path, 1048576)
    end
    if not value then return nil end
    value = value:gsub("^\239\187\191", "")
    local ok, data = pcall(Json.decode, value, 1, nil)
    return ok and type(data)=="table" and data or nil
end

local devices = {auto=true,cpu=true,cuda=true}
local portable = package.loaded["kite.Portable"]

local function pathValue(value)
    if type(value) == "string" and value:match("%S") then return value end
end

function M.config()
    local profile = assert(Bridge.decodedPath("?user"))
    local home = portable and portable.home
    if not home then
        local folder = Bridge.joinPath(profile, "Hephaestus")
        if exists(Bridge.joinPath(folder, "native.json")) then
            home = folder
        else
            local link = Bridge.readFile(Bridge.joinPath(folder, "location.txt"))
            if link and (link:match("^/") or link:match("^%a:[/\\]")) then home = link end
        end
    end
    local stored = readJson(Bridge.joinPath(home or profile, "config/kite.Automatons.json")) or {}
    home = home or pathValue(stored.home) or pathValue(os.getenv("HEPHAESTUS_HOME"))
    if not home and jit and jit.os == "OSX" and os.getenv("HOME") then
        home = Bridge.joinPath(os.getenv("HOME"), "Library/Application Support/Kiterow/Hephaestus")
    end
    home = home or Bridge.joinPath(profile, "Hephaestus")
    local function location(value)
        if not pathValue(value) then return nil end
        if value:match("^[/\\]") or value:match("^%a:[/\\]") then return value end
        return Bridge.joinPath(home, value)
    end
    return {version=1, home=home, device=devices[stored.device] and stored.device or "auto",
        separator=location(stored.separator), separator_models=location(stored.separator_models)}
end

function M.notice(message)
    aegisub.dialog.display({{class="textbox",text=tostring(message or ""),x=0,y=0,width=70,height=18}}, {"Close"})
end

function M.missing(id, detail)
    return entry(id).name .. " is not ready.\n" .. tostring(detail or "Hephaestus is not installed.")
        .. "\n\nOpen " .. M.root .. "/Manage and install " .. entry(id).name .. "."
end

local function installation(home)
    local path = Bridge.joinPath(home, "native.json")
    local state = readJson(path)
    if not state or state.version ~= M.version then return nil end
    local id = state.release
    if id == "portable" or type(id) == "string" and #id == 64 and id:match("^%x+$") then
        return Bridge.joinPath(home, "releases/" .. id), state
    end
end

local function binaryAt(root)
    if root then
        local binary = Bridge.joinPath(root, Bridge.isWindows and "bin/hephaestus.exe" or "bin/hephaestus")
        if exists(binary) then return binary end
    end
end

local tools = {ffmpeg=true,ffprobe=true}
function M.tool(name)
    if not tools[name] then return nil, "Unknown media tool." end
    local home = M.config().home
    local root = installation(home)
    if root then
        local path = Bridge.joinPath(root, "tools/bin/" .. name .. (Bridge.isWindows and ".exe" or ""))
        if exists(path) then return path end
    end
    if not Bridge.isWindows then
        for dir in ((os.getenv("PATH") or "") .. ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/opt/local/bin"):gmatch("[^:]+") do
            if dir:sub(1,1)=="/" then
                local path = Bridge.joinPath(dir,name)
                if exists(path) then return path end
            end
        end
    end
    return nil, name .. " is missing. Open " .. M.root .. "/Manage and install Audio."
end

local function selected(state, item)
    if not state or type(state.modules) ~= "table" then return false end
    for _, name in ipairs(state.modules or {}) do
        if name == (item.module or item.name:lower()) then return true end
    end
    return false
end

function M.nativeBinary(id)
    local root, state = installation(M.config().home)
    if id and not selected(state, entry(id)) then return nil end
    return binaryAt(root)
end

function M.register(id, entries)
    local item = entry(id)
    for _, action in ipairs(entries) do
        local suffix = action[1]
        if suffix==item.name or suffix=="AutoMask" or suffix=="PNG2ASS" then suffix="Open" end
        local path = M.root .. "/Automata/" .. item.name .. (suffix~="" and "/" .. suffix or "")
        aegisub.register_macro(path,action[2],action[3],action[4])
    end
end

local function localFrame(index)
    local props = aegisub.project_properties()
    local width, height = aegisub.video_size()
    local path = props and props.video_file
    assert(type(path) == "string" and path ~= "" and width and height,
        "Open a local video to use this tool without Aegisub frame access.")
    return {index=index, width=width, height=height, pitch=width*4, flipped=false,
        video={path=path, index=index}}
end

local function unixApi(ffi)
    local unpack = table.unpack or unpack
    ffi.cdef[[
        typedef struct HpJob HpJob;
        typedef struct HpFrame HpFrame;
        HpJob *hp_start(const char *, const char *, const char *, int, char *);
        int hp_step(HpJob *, const char *, const uint8_t **, size_t *);
        void hp_close(HpJob *);
        int hp_manage(const char *, const char *, char *);
        HpFrame *hp_frame(const uint8_t *, size_t, const char **, char *);
        void hp_release(HpFrame *);
        typedef struct HpWork HpWork;
        HpWork *hp_work(const char *, const char **, char *);
        void hp_work_close(HpWork *);
        int hp_stamp(const char *, char *);
    ]]
    local loaded, source
    local function library()
        local root = assert(installation(M.config().home), "Install Hephaestus for this platform first.")
        local path = Bridge.joinPath(root, "libs/libhephaestus_bridge." .. (ffi.os == "OSX" and "dylib" or "so"))
        if source ~= path then
            local ok, lib = pcall(ffi.load, path)
            if not ok then error("Cannot load the Hephaestus bridge for " .. ffi.os .. "/" .. ffi.arch .. ": " .. tostring(lib), 0) end
            loaded, source = lib, path
        end
        return loaded
    end
    local function randomToken()
        local src = assert(io.open("/dev/urandom", "rb"))
        local bytes = src:read(16)
        src:close()
        assert(bytes and #bytes == 16, "Cannot generate an identifier.")
        return (bytes:gsub(".", function(c) return ("%02x"):format(c:byte()) end))
    end
    local function stamp(path)
        local out = ffi.new("char[1024]")
        if library().hp_stamp(path, out) == 1 then return ffi.string(out) end
    end
    local function acquire(index)
        if index == nil then return nil end
        if type(aegisub.get_frame) ~= "function" then return localFrame(index) end
        assert(type(index)=="number" and index>=0 and index==math.floor(index), "Invalid frame index.")
        local lib = library()
        local frame = aegisub.get_frame(index, false)
        if not frame then return nil end
        local width, height = frame:width(), frame:height()
        local data, pitch, flipped = frame:data()
        local bytes = pitch * height
        assert(data ~= nil and width>0 and height>0 and pitch>=width*4 and bytes<=512*1024*1024, "Invalid BGRA frame dimensions.")
        local err, name = ffi.new("char[1024]"), ffi.new("const char *[1]")
        local lease = lib.hp_frame(ffi.cast("const uint8_t *", data), bytes, name, err)
        if lease == nil then error("Cannot share frame " .. index .. ": " .. ffi.string(err), 0) end
        local info = {index=index,width=width,height=height,pitch=pitch,flipped=not not flipped,mapping=ffi.string(name[0])}
        return info, function()
            if lease ~= nil then lib.hp_release(lease); lease=nil end
            frame = nil
        end
    end
    local function withFrame(index, callback)
        local frame, release = acquire(index)
        local ok, value = pcall(callback,frame)
        if release then release() end
        if not ok then error(value,0) end
        return value
    end
    local function withWorkDir(root, callback)
        local lib, err = library(), ffi.new("char[1024]")
        local name = ffi.new("const char *[1]")
        local handle = lib.hp_work(root, name, err)
        if handle == nil then error("Cannot create the timing folder: " .. ffi.string(err), 0) end
        local ok, first, second = pcall(callback, ffi.string(name[0]))
        lib.hp_work_close(handle)
        if not ok then error(first,0) end
        return first, second
    end
    local function run(exe,args,request,onFrame,background)
        local lib,err = library(),ffi.new("char[1024]")
        local job = lib.hp_start(exe,Json.encode(args),request,background and 1 or 0,err)
        if job == nil then return nil,ffi.string(err) end
        local ok,result,message,code = pcall(function()
            local output, length = ffi.new("const uint8_t *[1]"), ffi.new("size_t[1]")
            local reply
            while true do
                if aegisub.progress.is_cancelled() then return nil,"Cancelled.",130 end
                local state = lib.hp_step(job,reply,output,length)
                reply = nil
                if state ~= 0 then
                    local text = ffi.string(output[0],length[0])
                    if state == 1 then return text end
                    if state == -1 then return nil,text,1 end
                    local index = tonumber(text:match("^@frame (%d+)\n$"))
                    assert(state==2 and onFrame and index, "Unexpected frame request.")
                    reply = onFrame(index)
                end
            end
        end)
        lib.hp_close(job)
        if not ok then return nil,tostring(result) end
        return result,message,code
    end
    local function launch(exe,args)
        if aegisub.progress.is_cancelled() then return false,"Cancelled." end
        if not M.nativeBinary() then
            if ffi.os == "OSX" and exe:lower():match("%.app/*$") then
                return Bridge.runProcess{executable="/usr/bin/open",
                    args={"-n",exe,"--args",unpack(args)}}
            end
            if exe:sub(1,1) ~= "/" or not Bridge.fileExists(exe) then
                return false, "Select the Hephaestus installer for this platform."
            end
            local start = [=[test -x "$1" || { echo "The installer needs execute permission." >&2; exit 126; }
"$@" </dev/null >/dev/null 2>&1 &]=]
            return Bridge.runProcess{executable="/bin/sh",args={"-c",start,"hephaestus",exe,unpack(args)}}
        end
        local err = ffi.new("char[1024]")
        if library().hp_manage(exe,Json.encode(args),err)==0 then return false,ffi.string(err) end
        return true
    end
    return {run=run,launch=launch,fileExists=Bridge.fileExists,readFile=Bridge.readFile,stamp=stamp,
        randomToken=randomToken,acquire=acquire,withFrame=withFrame,withWorkDir=withWorkDir}
end

local windows, unix
function M.native()
    if windows then return windows end
    local ffi, bit = require("ffi"), require("bit")
    if ffi.os == "OSX" or ffi.os == "Linux" then
        unix = unix or unixApi(ffi)
        return unix
    end
    assert(ffi.os == "Windows", "Unsupported platform: " .. ffi.os)

    if not pcall(ffi.typeof, "HephaestusJobInfo") then
        ffi.cdef[[
typedef struct {uint32_t size; void *descriptor; int inherit;} HephaestusSecurity;
typedef struct {
    uint32_t size; wchar_t *reserved, *desktop, *title;
    uint32_t x,y,width,height,columns,rows,fill,flags;
    uint16_t show,reservedSize; uint8_t *reservedData; void *input,*output,*errors;
} HephaestusStartup;
typedef struct {void *process,*thread; uint32_t pid,tid;} HephaestusChild;
typedef struct {HephaestusStartup startup; void *attributes;} HephaestusStartupEx;
typedef struct {
    int64_t processTime,jobTime; uint32_t flags; size_t workingMin,workingMax;
    uint32_t processLimit; uintptr_t affinity; uint32_t priority,scheduling;
} HephaestusJobLimits;
typedef struct { HephaestusJobLimits basic; uint64_t io[6]; size_t memory[4]; } HephaestusJobInfo;
        ]]
    end
    if not pcall(ffi.typeof, "HephaestusFind") then
        ffi.cdef[[
typedef struct {uint32_t attributes; uint32_t times[6]; uint32_t sizeHigh,sizeLow,reserved0,reserved1; wchar_t name[260]; wchar_t alternate[14];} HephaestusFind;
        ]]
    end
    ffi.cdef[[
void *HephJob(HephaestusSecurity *,const wchar_t *) __asm__("CreateJobObjectW");
int HephJobInfo(void *,int,void *,uint32_t) __asm__("SetInformationJobObject");
int HephAssign(void *,void *) __asm__("AssignProcessToJobObject");
uint32_t HephResume(void *) __asm__("ResumeThread");
int HephAnonymous(void **,void **,HephaestusSecurity *,uint32_t) __asm__("CreatePipe");
int HephAttributeList(void *,uint32_t,uint32_t,size_t *) __asm__("InitializeProcThreadAttributeList");
int HephAttribute(void *,uint32_t,uintptr_t,void *,size_t,void *,size_t *) __asm__("UpdateProcThreadAttribute");
void HephDeleteAttributes(void *) __asm__("DeleteProcThreadAttributeList");
int HephOpenHash(void **,const wchar_t *,const wchar_t *,uint32_t) __asm__("BCryptOpenAlgorithmProvider");
int HephHash(void *,uint8_t *,uint32_t,const uint8_t *,uint32_t,uint8_t *,uint32_t) __asm__("BCryptHash");
int HephCloseHash(void *,uint32_t) __asm__("BCryptCloseAlgorithmProvider");

uint32_t HephImage(void *,wchar_t *,uint32_t) __asm__("GetModuleFileNameW");
wchar_t *HephEnvironment(void) __asm__("GetEnvironmentStringsW");
int HephReleaseEnvironment(wchar_t *) __asm__("FreeEnvironmentStringsW");
int HephLength(const wchar_t *) __asm__("lstrlenW");
int HephCompare(const wchar_t *,int,const wchar_t *,int,int) __asm__("CompareStringOrdinal");
uint32_t HephFullPath(const wchar_t *,uint32_t,wchar_t *,wchar_t **) __asm__("GetFullPathNameW");
uint32_t HephAttributes(const wchar_t *) __asm__("GetFileAttributesW");
int HephAttributesEx(const wchar_t *,int,uint32_t *) __asm__("GetFileAttributesExW");
void *HephOpenFile(const wchar_t *,uint32_t,uint32_t,void *,uint32_t,uint32_t,void *) __asm__("CreateFileW");
int HephFileSize(void *,int64_t *) __asm__("GetFileSizeEx");
int HephCreateProcess(const wchar_t *,wchar_t *,void *,void *,int,uint32_t,void *,const wchar_t *,HephaestusStartup *,HephaestusChild *) __asm__("CreateProcessW");
int HephWide(uint32_t,uint32_t,const char *,int,wchar_t *,int) __asm__("MultiByteToWideChar");
void *HephPipe(const wchar_t *,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t,HephaestusSecurity *) __asm__("CreateNamedPipeW");
int HephConnect(void *,void *) __asm__("ConnectNamedPipe");
int HephClient(void *,uint32_t *) __asm__("GetNamedPipeClientProcessId");
int HephRead(void *,void *,uint32_t,uint32_t *,void *) __asm__("ReadFile");
int HephWrite(void *,const void *,uint32_t,uint32_t *,void *) __asm__("WriteFile");
int HephClose(void *) __asm__("CloseHandle");
uint64_t HephTicks(void) __asm__("GetTickCount64");
uint32_t HephWait(void *,uint32_t) __asm__("WaitForSingleObject");
int HephExitCode(void *,uint32_t *) __asm__("GetExitCodeProcess");
int HephTerminate(void *,uint32_t) __asm__("TerminateProcess");
uint32_t HephError(void) __asm__("GetLastError");
int HephRandom(void *,uint8_t *,uint32_t,uint32_t) __asm__("BCryptGenRandom");
int HephProcessToken(void *,uint32_t,void **) __asm__("OpenProcessToken");
int HephTokenInfo(void *,int,void *,uint32_t,uint32_t *) __asm__("GetTokenInformation");
int HephFormatSid(void *,char **) __asm__("ConvertSidToStringSidA");
int HephDescriptor(const wchar_t *,uint32_t,void **,uint32_t *) __asm__("ConvertStringSecurityDescriptorToSecurityDescriptorW");
void *HephFree(void *) __asm__("LocalFree");
void *HephMapping(void *,HephaestusSecurity *,uint32_t,uint32_t,uint32_t,const char *) __asm__("CreateFileMappingA");
void *HephMapView(void *,uint32_t,uint32_t,uint32_t,size_t) __asm__("MapViewOfFile");
int HephUnmap(const void *) __asm__("UnmapViewOfFile");
void *HephCurrentProcess(void) __asm__("GetCurrentProcess");
int HephDuplicate(void *,void *,void *,void **,uint32_t,int,uint32_t) __asm__("DuplicateHandle");
int HephMakeDir(const wchar_t *,HephaestusSecurity *) __asm__("CreateDirectoryW");
int HephRemoveDir(const wchar_t *) __asm__("RemoveDirectoryW");
int HephDeleteFile(const wchar_t *) __asm__("DeleteFileW");
void *HephFindFirst(const wchar_t *,HephaestusFind *) __asm__("FindFirstFileW");
int HephFindNext(void *,HephaestusFind *) __asm__("FindNextFileW");
int HephFindClose(void *) __asm__("FindClose");
    ]]

    local kernel = ffi.load("kernel32")
    local advapi = ffi.load("advapi32")
    local bcrypt = ffi.load("bcrypt")

    local function wide(value)
        assert(not value:find("\0", 1, true), "Invalid Windows path or argument.")
        local size = kernel.HephWide(65001, 8, value, -1, nil, 0)
        assert(size > 0, "Invalid UTF-8 path or argument.")
        local result = ffi.new("wchar_t[?]", size)
        assert(kernel.HephWide(65001, 8, value, -1, result, size) == size)
        return result
    end

    local function executablePath(path)
        local input = wide(path:gsub("/", "\\"))
        local size = kernel.HephFullPath(input, 0, nil, nil)
        assert(size > 0 and size <= 32767, "Invalid Windows executable path.")
        local resolved = ffi.new("wchar_t[?]", size)
        local length = kernel.HephFullPath(input, size, resolved, nil)
        assert(length > 0 and length < size, "Could not resolve the executable path.")
        local unc = resolved[0] == 92 and resolved[1] == 92
        if unc and (resolved[2] == 63 or resolved[2] == 46) and resolved[3] == 92 then return resolved end
        local prefix = unc and "\\\\?\\UNC\\" or "\\\\?\\"
        local skip = unc and 2 or 0
        local result = ffi.new("wchar_t[?]", #prefix + length + 1 - skip)
        for i = 1, #prefix do result[i-1] = prefix:byte(i) end
        ffi.copy(result + #prefix, resolved + skip, (length + 1 - skip) * ffi.sizeof("wchar_t"))
        return result
    end

    local function fileExists(path)
        if type(path) ~= "string" or path == "" then return false end
        local ok, resolved = pcall(executablePath, path)
        if not ok then return false end
        local attributes = kernel.HephAttributes(resolved)
        return attributes ~= 0xffffffff and bit.band(attributes, 16) == 0
    end

    local function stamp(path)
        if type(path) ~= "string" or path == "" then return nil end
        local data = ffi.new("uint32_t[9]")
        local ok, found = pcall(function() return kernel.HephAttributesEx(executablePath(path), 0, data) ~= 0 end)
        if not (ok and found) or bit.band(data[0], 16) ~= 0 then return nil end
        return ("%.0f|%08x%08x"):format(data[7] * 4294967296 + data[8], data[6], data[5])
    end

    local function readFile(path, limit)
        if type(path) ~= "string" or path == "" then return nil end
        local ok, handle = pcall(function() return kernel.HephOpenFile(executablePath(path), 0x80000000, 7, nil, 3, 0x80, nil) end)
        if not ok or handle == ffi.cast("void *", -1) then return nil end
        local size, count, buffer, chunks = ffi.new("int64_t[1]"), ffi.new("uint32_t[1]"), ffi.new("uint8_t[65536]"), {}
        local total, good = 0, kernel.HephFileSize(handle, size) ~= 0 and size[0] <= limit
        while good do
            if kernel.HephRead(handle, buffer, ffi.sizeof(buffer), count, nil) == 0 then good = false; break end
            if count[0] == 0 then break end
            total = total + count[0]
            if total > limit then good = false; break end
            chunks[#chunks + 1] = ffi.string(buffer, count[0])
        end
        kernel.HephClose(handle)
        return good and table.concat(chunks) or nil
    end

    local function systemError(operation)
        return operation .. " (Windows " .. tonumber(kernel.HephError()) .. ")."
    end

    local function createJob()
        local job = kernel.HephJob(nil, nil)
        assert(job ~= nil, systemError("Create session job"))
        local limits = ffi.new("HephaestusJobInfo")
        limits.basic.flags = 0x2000
        if kernel.HephJobInfo(job, 9, limits, ffi.sizeof(limits)) == 0 then
            local detail = systemError("Set session job limits")
            kernel.HephClose(job)
            error(detail, 0)
        end
        return job
    end

    local function randomToken()
        local random = ffi.new("uint8_t[16]")
        assert(bcrypt.HephRandom(nil, random, 16, 2) == 0, "Could not create a session identifier.")
        return (ffi.string(random, 16):gsub(".", function(c) return ("%02x"):format(c:byte()) end))
    end

    local accountRule
    local function sessionRule()
        if accountRule then return accountRule end
        local token, length = ffi.new("void *[1]"), ffi.new("uint32_t[1]")
        assert(advapi.HephProcessToken(kernel.HephCurrentProcess(), 8, token) ~= 0, systemError("Open process token"))
        local ok, result = pcall(function()
            advapi.HephTokenInfo(token[0], 1, nil, 0, length)
            assert(length[0] > 0 and length[0] <= 65536, "Invalid account record size.")
            local record = ffi.new("uint8_t[?]", length[0])
            assert(advapi.HephTokenInfo(token[0], 1, record, length[0], length) ~= 0, systemError("Read account"))
            local text = ffi.new("char *[1]")
            assert(advapi.HephFormatSid(ffi.cast("void **",record)[0], text) ~= 0, systemError("Format account"))
            local sid = ffi.string(text[0])
            kernel.HephFree(text[0])
            assert(sid:match("^S%-%d+%-%d+[%d%-]*$"), "Invalid account identifier.")
            return wide("D:P(A;;GA;;;" .. sid .. ")")
        end)
        kernel.HephClose(token[0])
        if not ok then error(result,0) end
        accountRule = result
        return result
    end

    local function withSecurity(callback)
        local desc = ffi.new("void *[1]")
        assert(advapi.HephDescriptor(sessionRule(), 1, desc, nil) ~= 0, systemError("Session permissions"))
        local security = ffi.new("HephaestusSecurity")
        security.size, security.descriptor = ffi.sizeof(security), desc[0]
        local ok, result = pcall(callback, security)
        kernel.HephFree(desc[0])
        if not ok then error(result, 0) end
        return result
    end

    local function createPipe(name)
        name = name or "\\\\.\\pipe\\hephaestus-" .. randomToken()
        local pipe = withSecurity(function(security)
            local handle = kernel.HephPipe(wide(name), 0x80003, 0x09, 1, 65536, 65536, 0, security)
            assert(handle ~= ffi.cast("void *", -1), systemError("CreateNamedPipe"))
            return handle
        end)
        return pipe, name
    end

    local function clientReady(pipe, pid)
        if kernel.HephConnect(pipe, nil) == 0 and kernel.HephError() == 536 then return false end
        return kernel.HephClient(pipe, pid) ~= 0
    end

    local function backgroundReader(pipe, child, job, state)
        local count, buffer = ffi.new("uint32_t[1]"), ffi.new("uint8_t[4]")
        local pending, connected = "", false
        return function()
            if not connected then
                if not clientReady(pipe, count) then return false end
                assert(count[0] == child.pid, "Unexpected timing background client.")
                connected = true
            end
            if kernel.HephRead(pipe, buffer, 4 - #pending, count, nil) == 0 then return false end
            pending = pending .. ffi.string(buffer, count[0])
            if #pending < 4 then return false end
            assert(pending == "ack\n", "Invalid timing background request.")
            local copy = ffi.new("void *[1]")
            assert(kernel.HephDuplicate(kernel.HephCurrentProcess(), job, child.process, copy, 0, 0, 2) ~= 0,
                systemError("Keep the timing task running"))
            assert(kernel.HephWrite(pipe, "ok\n", 3, count, nil) ~= 0 and count[0] == 3, systemError("Confirm the timing task"))
            state.detached = true
            local deadline = tonumber(kernel.HephTicks()) + 5000
            while tonumber(kernel.HephTicks()) < deadline do
                if kernel.HephRead(pipe, buffer, 1, count, nil) == 0 and kernel.HephError() ~= 232 then break end
                if kernel.HephWait(child.process, 10) == 0 then break end
            end
            return true
        end
    end

    local function exchange(pipe, child, request, onFrame, maxReply, readBackground)
        local connected, closed, writeClosed, offset = false, false, false, 1
        local count, buffer = ffi.new("uint32_t[1]"), ffi.new("uint8_t[65536]")
        local chunks, length = {}, 0
        local deadline = tonumber(kernel.HephTicks()) + 15000
        while true do
            if aegisub.progress.is_cancelled() then return nil, "Cancelled.", 130 end
            if readBackground and readBackground() then return '{"background":true}' end
            if not connected then
                assert(tonumber(kernel.HephTicks()) <= deadline, "Timed out opening the Hephaestus session.")
                if clientReady(pipe, count) then
                    assert(count[0] == child.pid, "Unexpected session client.")
                    connected = true
                end
            end
            if connected and not closed then
                if request and not writeClosed and offset <= #request then
                    local part = request:sub(offset, offset + 16383)
                    local ok = kernel.HephWrite(pipe, part, #part, count, nil)
                    if ok ~= 0 then offset = offset + tonumber(count[0])
                    else
                        local code = kernel.HephError()
                        if code == 109 or code == 233 then writeClosed = true
                        elseif code ~= 232 then error(systemError("WriteFile"), 0) end
                    end
                end
                repeat
                    local ok = kernel.HephRead(pipe, buffer, ffi.sizeof(buffer), count, nil)
                    if ok == 0 then
                        local code = kernel.HephError()
                        if code == 109 or code == 233 then closed = true
                        elseif code ~= 232 then error(systemError("ReadFile"), 0) end
                        break
                    end
                    if count[0] == 0 then break end
                    length = length + tonumber(count[0])
                    assert(length <= maxReply, "The session response is too large.")
                    chunks[#chunks + 1] = ffi.string(buffer, count[0])
                    if onFrame and chunks[1]:sub(1, 1) == "@" then
                        assert(length < 80, "Invalid frame request.")
                        local control = table.concat(chunks)
                        if control:sub(-1) == "\n" then
                            local index = tonumber(control:match("^@frame (%d+)\n$"))
                            assert(index and (not request or offset > #request), "Unexpected frame request.")
                            request, offset = onFrame(index), 1
                            chunks, length = {}, 0
                        end
                    end
                until false
            end
            local state = kernel.HephWait(child.process, onFrame and 1 or 10)
            if state == 0 then
                if not child.running then break end
                child.running = false
            elseif state ~= 258 then error(systemError("WaitForSingleObject"), 0) end
        end
        assert(kernel.HephExitCode(child.process, count) ~= 0, systemError("GetExitCodeProcess"))
        local result, code = table.concat(chunks), tonumber(count[0])
        if code ~= 0 then return nil, result ~= "" and result or ("Hephaestus exited with code " .. code .. "."), code end
        assert(connected and length > 0 and (not request or offset > #request), "Hephaestus closed without completing the session.")
        return result
    end

    local function proofFor(secret, name)
        local algorithm, digest = ffi.new("void *[1]"), ffi.new("uint8_t[32]")
        assert(bcrypt.HephOpenHash(algorithm, wide("SHA256"), nil, 8) == 0, "HMAC-SHA256 unavailable.")
        local label = "Hephaestus IPC v1 " .. assert(name:match("([%x]+)$"))
        local status = bcrypt.HephHash(algorithm[0], secret, 32, label, #label, digest, 32)
        bcrypt.HephCloseHash(algorithm[0], 0)
        assert(status == 0, "Could not authenticate this session.")
        return ffi.string(digest, 32)
    end

    local function verify(pipe, process, expected)
        local count, buffer = ffi.new("uint32_t[1]"), ffi.new("uint8_t[32]")
        local connected, exited, proof = false, false, ""
        local deadline = tonumber(kernel.HephTicks()) + 15000
        while #proof < #expected do
            assert(tonumber(kernel.HephTicks()) <= deadline, "Hephaestus authentication timed out.")
            if aegisub.progress.is_cancelled() then return false end
            if not connected then
                if clientReady(pipe, count) then
                    assert(count[0] == process.pid, "Unexpected authentication client.")
                    connected = true
                end
            end
            if connected then
                local ok = kernel.HephRead(pipe, buffer, 32 - #proof, count, nil)
                if ok ~= 0 then proof = proof .. ffi.string(buffer, count[0])
                else
                    local code = kernel.HephError()
                    assert(code == 232, "The authentication channel closed early.")
                end
            end
            if #proof < 32 then
                local state = kernel.HephWait(process.process, 2)
                if state == 0 then
                    if exited then
                        kernel.HephExitCode(process.process, count)
                        error("Hephaestus closed before authentication (Windows " .. tonumber(count[0]) .. ").", 0)
                    end
                    exited = true
                else
                    assert(state == 258, systemError("WaitForSingleObject"))
                end
            end
        end
        local difference = 0
        for i = 1, 32 do difference = bit.bor(difference, bit.bxor(proof:byte(i), expected:byte(i))) end
        assert(difference == 0, "Invalid Hephaestus session proof.")
        return true
    end

    local function run(exe, args, request, onFrame, background)
        local pipe, name = createPipe()
        local process, auth, attributeList, job, backgroundPipe
        local state = {}
        local handles = ffi.new("void *[2]")
        local jobs = ffi.new("void *[1]")
        local function closeKey(i)
            if handles[i] ~= nil then kernel.HephClose(handles[i]); handles[i] = nil end
        end
        local ok, result, message, code = pcall(function()
            auth = createPipe(name .. "-auth")
            if background then backgroundPipe = createPipe(name .. "-background") end
            local secret = ffi.new("uint8_t[32]")
            assert(bcrypt.HephRandom(nil, secret, 32, 2) == 0, "Could not create a session key.")
            local proof = proofFor(secret, name)
            withSecurity(function(security)
                security.inherit = 1
                assert(kernel.HephAnonymous(handles, handles + 1, security, 64) ~= 0, systemError("CreatePipe"))
            end)
            local written = ffi.new("uint32_t[1]")
            local sent = kernel.HephWrite(handles[1], secret, 32, written, nil)
            ffi.fill(secret, 32, 0)
            closeKey(1)
            assert(sent ~= 0 and written[0] == 32, systemError("Write session key"))
            job = createJob()
            jobs[0] = job
            local size = ffi.new("size_t[1]")
            kernel.HephAttributeList(nil, 2, 0, size)
            assert(size[0] > 0, systemError("Size process attributes"))
            local attrs = ffi.new("uint8_t[?]", size[0])
            assert(kernel.HephAttributeList(attrs, 2, 0, size) ~= 0, systemError("Process attributes"))
            attributeList = attrs
            assert(kernel.HephAttribute(attrs, 0, 0x20002, handles, ffi.sizeof("void *"), nil, nil) ~= 0,
                systemError("Inherit session key"))
            assert(kernel.HephAttribute(attrs, 0, 0x2000D, jobs, ffi.sizeof(jobs), nil, nil) ~= 0,
                systemError("Attach session job"))
            local parts = {Bridge.quoteProcessArgument(exe), "--authenticate", tostring(tonumber(ffi.cast("uintptr_t", handles[0])))}
            for _, arg in ipairs(args) do parts[#parts + 1] = Bridge.quoteProcessArgument(arg) end
            parts[#parts + 1] = request and "--session" or "--output"
            parts[#parts + 1] = name
            local startup, child = ffi.new("HephaestusStartupEx"), ffi.new("HephaestusChild")
            startup.startup.size, startup.attributes = ffi.sizeof(startup), attrs
            assert(kernel.HephCreateProcess(executablePath(exe), wide(table.concat(parts, " ")), nil, nil, 1,
                0x08080000, nil, nil, ffi.cast("HephaestusStartup *", startup), child) ~= 0, systemError("CreateProcess"))
            process = child.process
            kernel.HephClose(child.thread)
            closeKey(0)
            if not verify(auth, child, proof) then return nil, "Cancelled.", 130 end
            local maxReply = (args[1] == "warp" or args[1] == "drawing") and 128 or 8
            local session = {process=process, pid=child.pid, running=true}
            return exchange(pipe, session, request, onFrame, maxReply * 1024 * 1024,
                backgroundPipe and backgroundReader(backgroundPipe, session, job, state))
        end)
        closeKey(0)
        closeKey(1)
        if attributeList then kernel.HephDeleteAttributes(attributeList) end
        jobs[0] = nil
        if auth then kernel.HephClose(auth) end
        if backgroundPipe then kernel.HephClose(backgroundPipe) end
        kernel.HephClose(pipe)
        if process ~= nil then
            if not state.detached and kernel.HephWait(process, 3000) == 258 then
                if job ~= nil then kernel.HephClose(job); job = nil end
                kernel.HephTerminate(process, 130)
                kernel.HephWait(process, 5000)
            end
            kernel.HephClose(process)
        end
        if job ~= nil then kernel.HephClose(job) end
        if not ok then return nil, tostring(result) end
        return result, message, code
    end

    local function managerEnvironment()
        local image = ffi.new("wchar_t[32768]")
        local length = kernel.HephImage(nil, image, 32768)
        if length == 0 or length >= 32768 then return nil end
        local strings = kernel.HephEnvironment()
        if strings == nil then return nil end
        strings = ffi.gc(strings, kernel.HephReleaseEnvironment)
        local name = "HEPHAESTUS_AEGISUB"
        local prefix = wide(name .. "=")
        local equals = string.byte("=")
        local offset, at = 0, nil
        while strings[offset] ~= 0 do
            local entry = strings + offset
            local count = kernel.HephLength(entry)
            if entry[0] ~= equals then
                local n = 0
                while n < count and entry[n] ~= equals do n = n + 1 end
                local order = kernel.HephCompare(entry, n, prefix, #name, 1)
                if order == 0 or order == 2 then
                    kernel.HephReleaseEnvironment(ffi.gc(strings, nil))
                    return nil
                end
                if order == 3 and not at then at = offset end
            end
            offset = offset + count + 1
        end
        at = at or offset
        local inserted = #name + length + 2
        local result = ffi.new("wchar_t[?]", offset + inserted + 1)
        local unit = ffi.sizeof("wchar_t")
        ffi.copy(result, strings, at * unit)
        ffi.copy(result + at, prefix, (#name + 1) * unit)
        ffi.copy(result + at + #name + 1, image, length * unit)
        ffi.copy(result + at + inserted, strings + at, (offset - at + 1) * unit)
        kernel.HephReleaseEnvironment(ffi.gc(strings, nil))
        return result
    end

    local function launch(exe, args, cancel)
        if aegisub.progress.is_cancelled() then return false, "Cancelled." end
        local parts = {Bridge.quoteProcessArgument(exe)}
        for _, arg in ipairs(args) do parts[#parts+1] = Bridge.quoteProcessArgument(arg) end
        local startup, child = ffi.new("HephaestusStartup"), ffi.new("HephaestusChild")
        local job
        startup.size = ffi.sizeof(startup)
        local ok, status, message = pcall(function()
            local env
            if args[1] == "manage" then
                if portable then env = managerEnvironment() end
            else
                job = createJob()
            end
            local createUnicodeEnvironment = 0x400
            local flags = 0x08000004 + (env and createUnicodeEnvironment or 0)
            assert(kernel.HephCreateProcess(executablePath(exe), wide(table.concat(parts, " ")), nil, nil, 0,
                flags, env, nil, startup, child) ~= 0, systemError("CreateProcess"))
            if job then assert(kernel.HephAssign(job, child.process) ~= 0, systemError("Attach session job")) end
            assert(kernel.HephResume(child.thread) ~= 0xffffffff, systemError("Resume process"))
            kernel.HephClose(child.thread)
            child.thread = nil
            if not job then return true end
            local cancelled, deadline = false, nil
            while true do
                local state = kernel.HephWait(child.process, 100)
                if state == 0 then break end
                assert(state == 258, systemError("WaitForSingleObject"))
                if not cancelled and aegisub.progress.is_cancelled() then
                    cancelled = true
                    if cancel then
                        assert(Bridge.writeFile(cancel, "cancel"))
                        deadline = tonumber(kernel.HephTicks()) + 5000
                    else kernel.HephClose(job); job = nil end
                end
                if deadline and tonumber(kernel.HephTicks()) >= deadline then
                    kernel.HephClose(job)
                    job, deadline = nil, nil
                end
            end
            if cancelled then return false, "Cancelled." end
            local code = ffi.new("uint32_t[1]")
            assert(kernel.HephExitCode(child.process, code) ~= 0, systemError("GetExitCodeProcess"))
            if code[0] ~= 0 then return false, ("The process exited with code 0x%08x."):format(tonumber(code[0])) end
            return true
        end)
        if job ~= nil then kernel.HephClose(job) end
        if not ok and child.process ~= nil then
            kernel.HephTerminate(child.process, 130)
            kernel.HephWait(child.process, 5000)
        end
        if child.thread ~= nil then kernel.HephClose(child.thread) end
        if child.process ~= nil then kernel.HephClose(child.process) end
        if not ok then return false, tostring(status) end
        return status, message
    end

    local pagingFile = ffi.cast("void *", ffi.new("intptr_t", -1))

    local function acquire(index)
        if index == nil then return nil end
        if type(aegisub.get_frame) ~= "function" then return localFrame(index) end
        assert(type(index) == "number" and index >= 0 and index == math.floor(index), "Invalid frame index.")
        local frame = aegisub.get_frame(index, false)
        if not frame then return nil end
        local w,h = frame:width(),frame:height()
        local data,pitch,flipped = frame:data()
        local bytes = pitch*h
        assert(data ~= nil and w > 0 and h > 0 and pitch >= w*4 and bytes <= 512*1024*1024, "Invalid BGRA frame dimensions.")
        local name = "Local\\hephaestus-frame-" .. randomToken()
        local mapping = withSecurity(function(security)
            local handle = kernel.HephMapping(pagingFile,security,4,0,bytes,name)
            local code = tonumber(kernel.HephError())
            assert(handle ~= nil, "Could not allocate frame " .. index .. " (Windows " .. code .. ").")
            if code == 183 then kernel.HephClose(handle); error("Frame mapping name collision.",0) end
            return handle
        end)
        local view = kernel.HephMapView(mapping,2,0,0,bytes)
        if view == nil then
            local code = tonumber(kernel.HephError())
            kernel.HephClose(mapping)
            error("Could not map frame " .. index .. " (Windows " .. code .. ").",0)
        end
        local ok,result=pcall(function() ffi.copy(view, (frame:data()), bytes) end)
        kernel.HephUnmap(view)
        if not ok then kernel.HephClose(mapping); error(result,0) end
        return {index=index,width=w,height=h,pitch=pitch,flipped=not not flipped,mapping=name},function()
            if mapping ~= nil then kernel.HephClose(mapping); mapping=nil end
        end
    end

    local function withFrame(index, callback)
        local frame,release=acquire(index)
        local ok,result=pcall(callback,frame)
        if release then release() end
        if not ok then error(result,0) end
        return result
    end

    local function dropWorkDir(dir)
        local base, found = executablePath(dir), ffi.new("HephaestusFind")
        local find = kernel.HephFindFirst(executablePath(dir .. "\\*"), found)
        if find ~= ffi.cast("void *", -1) then
            local size, n = ffi.sizeof("wchar_t"), 0
            while base[n] ~= 0 do n = n + 1 end
            repeat
                if bit.band(found.attributes, 16) == 0 then
                    local m = 0
                    while found.name[m] ~= 0 do m = m + 1 end
                    local path = ffi.new("wchar_t[?]", n + m + 2)
                    ffi.copy(path, base, n * size)
                    path[n] = 92
                    ffi.copy(path + n + 1, found.name, m * size)
                    kernel.HephDeleteFile(path)
                end
            until kernel.HephFindNext(find, found) == 0
            kernel.HephFindClose(find)
        end
        kernel.HephRemoveDir(base)
    end

    local function withWorkDir(root, callback)
        local dir = root:gsub("[\\/]+$", "") .. "\\hp-timing-" .. randomToken()
        withSecurity(function(security)
            assert(kernel.HephMakeDir(executablePath(dir), security) ~= 0, systemError("Create the timing work folder"))
        end)
        local ok, first, second = pcall(callback, dir)
        dropWorkDir(dir)
        if not ok then error(first, 0) end
        return first, second
    end

    windows = {run=run, launch=launch, fileExists=fileExists, stamp=stamp, readFile=readFile, randomToken=randomToken, acquire=acquire, withFrame=withFrame, withWorkDir=withWorkDir}
    return windows
end

local function installerHint()
    return "Copy the complete Hephaestus " .. M.version .. " package or select the local installer."
end

function M.open()
    local binary = M.nativeBinary()
    if not binary then
        local button = aegisub.dialog.display({{class="textbox", text=installerHint(), x=0,y=0,width=65,height=5}},
            {"Select installer","Close"}, {close="Close"})
        if button ~= "Select installer" then return end
        binary = aegisub.dialog.open("Select the Hephaestus installer", "", "", Bridge.isWindows and "Executable (*.exe)|*.exe" or "All files (*)|*", false, true)
        if not binary then return end
    end
    aegisub.progress.title("Hephaestus")
    local ok, detail = M.native().launch(binary, {"manage", "--home", M.config().home,
        "--aegisub", portable and portable.profile or Bridge.decodedPath("?user")})
    if not ok and detail ~= "Cancelled." then M.notice(detail) end
end

function M.frameTime(index)
    local lo,hi=aegisub.ms_from_frame(index),aegisub.ms_from_frame(index+1)
    while lo<hi do
        local mid=math.floor((lo+hi+1)/2)
        if aegisub.frame_from_ms(mid)<=index then lo=mid else hi=mid-1 end
    end
    return math.max(0,lo)
end

function M.nativeCall(exe, arguments, input, frameRange)
    local request = input and (Json.encode(input) .. "\n")
    local release, serve
    if frameRange then
        local frames = M.native()
        serve = function(index)
            assert(index >= frameRange.first and index < frameRange.last, "Frame outside selected time range.")
            if release then release(); release = nil end
            local frame
            frame, release = frames.acquire(index)
            assert(frame, "Could not read video frame " .. index .. ".")
            aegisub.progress.set(100 * (index - frameRange.first + 1) / (frameRange.last - frameRange.first))
            return Json.encode(frame) .. "\n"
        end
    end
    local background = arguments[1] == "timing" and type(input) == "table" and input.automatic == true and input.audio_view == "tools"
    local ok, result, message, code = pcall(M.native().run, exe, arguments, request, serve, background)
    if release then release() end
    if not ok then error(result, 0) end
    if not result then
        if code == 130 then return nil end
        error(message, 0)
    end
    local value, ending, reason = Json.decode(result, 1, Json.null)
    if reason or result:sub(ending):match("%S") then error(reason or "Invalid Hephaestus response.", 0) end
    if value == Json.null then return nil end
    assert(type(value) == "table", "Invalid Hephaestus response.")
    return value
end

do
    local key = "kite.warp.v1"
    local Ops, Context, Arch, Y, Json, Re
    local geometry = {an=true,a=true,pos=true,org=true,fr=true,frz=true,frx=true,fry=true,
        fax=true,fay=true,fscx=true,fscy=true,clip=true,iclip=true,p=true,pbo=true}
    local transform = {fr="angle",frz="angle",frx="angle_x",fry="angle_y",fax="shear_x",fay="shear_y",fscx="scale_x",fscy="scale_y"}
    local fields = {"text","style","layer","actor","effect","start_time","end_time","margin_l","margin_r","margin_t","margin_b","comment","extra"}

    local function dependencies()
        Ops = require("kite.Core").LineOps
        Context = require("kite.AssContext")
        Arch = require("arch.Perspective")
        Y = require("tstools.Yutils")
        Json = require("l0.dkjson.vendor.dkjson")
        Re = require("aegisub.re")
    end

    local function check(ok, message)
        if not ok then error(message, 0) end
        return ok
    end

    local function num(n)
        check(type(n)=="number" and math.abs(n)<1e12,"The transformation produced an invalid coordinate.")
        return (("%.7f"):format(n):gsub("0+$",""):gsub("%.$",""))
    end

    local function decode(s)
        local data,_,err = Json.decode(s)
        check(type(data)=="table" and not err,err or "Could not read the sign metadata.")
        return data
    end

    local function tags(an,x,y,ox,oy)
        return {align={value=an},position={x=x,y=y},origin={x=ox,y=oy},
            angle={value=0},angle_x={value=0},angle_y={value=0},scale_x={value=100},
            scale_y={value=100},shear_x={value=0},shear_y={value=0}}
    end

    local function plane(t,w,h,x,y,gw,gh,scale)
        local v = Arch.transformPoints(t,w,h,{{x,y},{x+gw,y},{x+gw,y+gh},{x,y+gh}},scale)
        local out = {}
        for i=1,4 do out[i]={v[i][1],v[i][2]} end
        return out
    end

    local function encodeQuad(q,w,h,an,scale,origin)
        check(type(q)=="table" and #q==4,"The result is missing corner coordinates.")
        local t=tags(an,0,0,origin[1],origin[2])
        Arch.tagsFromQuad(t,q,w,h,1,scale)
        local text="\\an"..an.."\\pos("..num(t.position.x)..","..num(t.position.y)..")\\org("..num(t.origin.x)..","..num(t.origin.y)..")"
        for _,pair in ipairs({{"frz","angle"},{"frx","angle_x"},{"fry","angle_y"},{"fax","shear_x"},{"fay","shear_y"},{"fscx","scale_x"},{"fscy","scale_y"}}) do
            text=text.."\\"..pair[1]..num(t[pair[2]].value)
        end
        return text
    end

    local function clipData(call)
        if not call then return end
        local args=Ops.splitArguments(call.value)
        local path,factor
        if #args==4 then
            local x,y,r,b=tonumber(args[1]),tonumber(args[2]),tonumber(args[3]),tonumber(args[4])
            check(x and y and r and b,"Invalid rectangular clip.")
            if x>r then x,r=r,x end
            if y>b then y,b=b,y end
            path=("m %s %s l %s %s %s %s %s %s"):format(x,y,r,y,r,b,x,b)
            factor=1
        else
            check(#args==1 or #args==2,"Invalid vector clip.")
            local level=#args==2 and tonumber(args[1]) or 1
            check(level and level>=1 and level<=32 and level%1==0,"Invalid clip scale.")
            path,factor=args[#args],2^(level-1)
        end
        return {path=path,factor=factor,inverse=call.name=="iclip"}
    end

    local function paint(style)
        return {fill=style.color1,border=style.color3,shadow=style.color4,
            outline=style.outline or 0,outlineY=style.outline or 0,box=style.borderstyle==3,sx=style.shadow or 0,sy=style.shadow or 0}
    end

    local function colorPart(color,value,alpha)
        color=tostring(color or ""):upper():match("H(%x+)") or "00FFFFFF"
        value=tostring(value or ""):upper():match("H(%x+)") or "0"
        color=("00000000"..color):sub(-8)
        return "&H"..(alpha and (("00"..value):sub(-2)..color:sub(-6)) or (color:sub(1,2)..("000000"..value):sub(-6))).."&"
    end

    local function updatePaint(p,call)
        local n,v=call.name,call.value
        local channel=({c="fill",["1c"]="fill",["3c"]="border",["4c"]="shadow",["1a"]="fill",["3a"]="border",["4a"]="shadow"})[n]
        if channel then p[channel]=colorPart(p[channel],v,n:sub(-1)=="a")
        elseif n=="alpha" then
            for _,k in ipairs({"fill","border","shadow"}) do p[k]=colorPart(p[k],v,true) end
        elseif n=="bord" then p.outline=tonumber(v) or p.outline;p.outlineY=p.outline
        elseif n=="xbord" then p.outline=tonumber(v) or p.outline
        elseif n=="ybord" then p.outlineY=tonumber(v) or p.outlineY
        elseif n=="shad" then p.sx,p.sy=tonumber(v) or 0,tonumber(v) or 0
        elseif n=="xshad" then p.sx=tonumber(v) or 0
        elseif n=="yshad" then p.sy=tonumber(v) or 0 end
    end

    local function layout(line,ctx,scale)
        local base=check(ctx.styles[line.style],"Style not found: "..line.style..".")
        local opts={style=base,styles=ctx.styles,meta=ctx.meta,sub=ctx.sub}
        local an=Context.alignment(line.text,base)
        local x,y=Context.position(line,opts)
        local ox,oy=Context.origin(line,opts)
        check(x and y and ox and oy,"Could not resolve the line anchor.")
        local t=tags(an,x,y,ox,oy)
        local function styleGeometry(st)
            t.angle.value,t.scale_x.value,t.scale_y.value=st.angle or 0,st.scale_x or 100,st.scale_y or 100
            t.angle_x.value,t.angle_y.value,t.shear_x.value,t.shear_y.value=0,0,0,0
        end
        styleGeometry(base)
        local style,reset,prefix,appearance=Ops.deepCopy(base),base,"",paint(base)
        local rows,drawings,fonts,styleCache={{}},{},{},{}
        local seen,whole,wrap=false,true,tonumber(ctx.meta.WrapStyle) or 0
        local visual={}
        local weight,explicitWeight=base.bold and 700 or 400,false
        local pbo=0
        local clip, originalClip
        local function fontFor(st)
            local k=table.concat({st.fontname,tostring(st.fontsize),tostring(st.bold),tostring(st.italic),
                tostring(st.underline),tostring(st.strikeout)},"\t")
            if not fonts[k] then
                local ms=Ops.deepCopy(st)
                ms.spacing,ms.scale_x,ms.scale_y=0,100,100
                fonts[k]=Y.decode.create_font(st.fontname,not not st.bold,not not st.italic,
                    not not st.underline,not not st.strikeout,st.fontsize,1,1,0)
                styleCache[k]=ms
            end
            return fonts[k],styleCache[k],k
        end
        local effect=(line.effect or ""):lower()
        check(not effect:match("^%s*banner") and not effect:match("^%s*scroll"),"Convert the scrolling or banner effect to static lines before editing.")
        for _,s in ipairs(Ops.scanSections(line.text)) do
            if s.type=="override" then
                for _,c in ipairs(Ops.tagCalls("{"..s.text.."}")) do
                    local n=c.name
                    check(n~="move" and n~="t" and n~="k" and n~="kf" and n~="ko" and n~="kt",
                        "Convert movement, transforms and karaoke to static lines before editing.")
                    if n=="clip" or n=="iclip" then
                        check(not clip,"The line contains multiple clips.")
                        clip=clipData(c)
                        originalClip=c.raw
                    elseif n=="r" then
                        local st=c.value=="" and base or check(ctx.styles[c.value],"Style not found: "..c.value..".")
                        if seen then
                            check((st.angle or 0)==t.angle.value and (st.scale_x or 100)==t.scale_x.value and (st.scale_y or 100)==t.scale_y.value
                                and t.angle_x.value==0 and t.angle_y.value==0 and t.shear_x.value==0 and t.shear_y.value==0,
                                "Split text runs with different source geometry before editing.")
                            whole=false
                        end
                        styleGeometry(st)
                        weight,explicitWeight=st.bold and 700 or 400,false
                        appearance=paint(st)
                    elseif transform[n] then
                        local v=tonumber(c.value)
                        check(v and (not seen or t[transform[n]].value==v),"Split text runs with different source geometry before editing.")
                        t[transform[n]].value=v
                    elseif n=="q" then wrap=tonumber(c.value) or wrap
                    elseif n=="pbo" then pbo=tonumber(c.value) or 0
                    elseif n=="b" then
                        local v=tonumber(c.value)
                        check(v and v%1==0 and v>=-1 and v<=1000,"Font weight is out of range.")
                        weight,explicitWeight=v==0 and 400 or (v==1 or v==-1) and 700 or v,v>1
                    end
                    updatePaint(appearance,c)
                end
                style,reset=Context.applyInlineStyleTags(style,s.text,ctx.styles,reset,base)
                prefix=prefix.."{"..s.text.."}"
            elseif s.type=="comment" then
                prefix=prefix.."{"..s.text.."}"
            elseif s.type=="drawing" then
                if s.text:match("%S") then
                    local factor=2^(s.drawing-1)
                    local xmin,ymin,xmax,ymax=Y.shape.bounding(s.text)
                    check(xmin and xmax>xmin and ymax>ymin,"The drawing has zero width or height.")
                    local g={shape=s.text,factor=factor,prefix=prefix,paint=Ops.deepCopy(appearance),drawing=true,
                        text="Drawing",width=(xmax-xmin)/factor,height=(ymax-ymin)/factor,spacing=0}
                    g.ascent=g.height-pbo/factor
                    drawings[#drawings+1]=g
                    rows[#rows][#rows[#rows]+1]=g
                    seen=true
                end
            else
                local font,measure,k=fontFor(style)
                local parts={}
                local function flush()
                    if #parts==0 then return end
                    local raw,measured={},{}
                    local shaped=explicitWeight or style.fontname:sub(1,1)=="@"
                    for i,unit in ipairs(parts) do
                        raw[i]=unit
                        measured[i]=(unit=="\\h" or unit=="\\n") and " " or unit
                        local cp=Ops.firstCodepoint(unit) or 0
                        if (cp>=0x590 and cp<=0x109f) or cp==0x200d or (cp>=0x1780 and cp<=0x17ff) then shaped=true end
                    end
                    local value=table.concat(measured)
                    if value:find("f[fil]") then shaped=true end
                    if shaped then
                        local desc={family=style.fontname,size=style.fontsize,weight=weight,italic=not not style.italic,
                            underline=not not style.underline,strikeout=not not style.strikeout,
                            spacing=style.spacing or 0,encoding=style.encoding or 1,kerning=tostring(ctx.meta.Kerning or ""):lower()=="yes"}
                        rows[#rows][#rows[#rows]+1]={text=table.concat(raw),measure=value,prefix=prefix,paint=Ops.deepCopy(appearance),
                            spacing=0,font=font,style=measure,k=k,run=desc}
                    else
                        for i,unit in ipairs(parts) do
                            rows[#rows][#rows[#rows]+1]={text=unit,measure=measured[i],prefix=prefix,paint=Ops.deepCopy(appearance),
                                spacing=style.spacing or 0,font=font,style=measure,k=k}
                        end
                    end
                    visual[#visual+1]=value
                    parts={}
                end
                for _,unit in ipairs(Ops.graphemes(s.text,Re)) do
                    if unit=="\\N" or (unit=="\\n" and wrap==2) then
                        flush();rows[#rows+1]={};visual[#visual+1]="\n"
                    else parts[#parts+1]=unit end
                    seen=true
                end
                flush()
            end
        end
        check(t.scale_x.value>0 and t.scale_y.value>0,"Input scales must be positive.")
        local result={anchor={x,y},layer=line.layer or 0,clip=clip,originalClip=originalClip,visible=table.concat(visual),glyphs={}}
        if #drawings==1 and #visual==0 and pbo==0 and not drawings[1].paint.box then
            local g=drawings[1]
            g.quad=plane(t,g.width,g.height,0,0,g.width,g.height,scale)
            g.text="Drawing"
            result.glyphs,result.drawing={g},true
            return result
        end
        if #drawings>0 then result.drawing,whole=true,false end
        local width,height=0,0
        for _,row in ipairs(rows) do
            while row[1] and row[1].text:match("^%s+$") do table.remove(row,1) end
            while row[#row] and row[#row].text:match("^%s+$") do row[#row]=nil end
            local advance,ascent,descent,run,runKey,runStart=0,0,0,"",nil,0
            for _,g in ipairs(row) do
                if g.drawing then
                    g.x=advance
                    advance=advance+g.width
                    ascent,descent=math.max(ascent,g.ascent),math.max(descent,g.height-g.ascent)
                    run,runKey,runStart="",nil,advance
                else
                    if runKey~=g.k then runKey,run,runStart=g.k,"",advance end
                    run=run..g.measure
                    local gw,gh,gd=aegisub.text_extents(g.style,g.measure)
                    gd=gd or 0
                    local nextX=runStart+aegisub.text_extents(g.style,run)
                    g.x,g.width,g.height,g.ascent=nextX-gw,gw,gh,gh-gd
                    advance,runStart=nextX+g.spacing,runStart+g.spacing
                    ascent,descent=math.max(ascent,g.ascent),math.max(descent,gd)
                end
            end
            if #row==0 then
                local _,h,d=aegisub.text_extents(base," ")
                ascent,descent=h-(d or 0),d or 0
            end
            row.width,row.height,row.ascent=advance,ascent+descent,ascent
            width,height=math.max(width,advance),height+row.height
        end
        check(width>0 and height>0,"Select a line with visible text.")
        local function margin(v,fallback) return v and v~=0 and v or fallback or 0 end
        local available=ctx.meta.PlayResX-margin(line.margin_l,base.margin_l)-margin(line.margin_r,base.margin_r)
        check(wrap==2 or width*t.scale_x.value/100<=available+.5,"This line wraps automatically. Insert explicit \\N breaks or use \\q2.")
        local shadows,boxes={},{}
        local function box(list,g,color,bx,by,bw,bh)
            local hex=("00000000"..(tostring(color):upper():match("H(%x+)") or "0")):sub(-8)
            if hex:sub(1,2)=="FF" then return end
            local fill="&H"..hex:sub(3).."&"
            local prefix=g.prefix.."{\\bord0\\shad0\\1c"..fill.."\\1a&H"..hex:sub(1,2).."&}"
            list[#list+1]={text="",shape="m 0 0 l "..num(bw).." 0 "..num(bw).." "..num(bh).." 0 "..num(bh),width=bw,height=bh,
                prefix=prefix,paint={fill=fill},quad=plane(t,width,height,bx,by,bw,bh,scale)}
        end
        local top=0
        for _,row in ipairs(rows) do
            local left=(width-row.width)*((an-1)%3)/2
            for _,g in ipairs(row) do
                local appearance=g.paint
                if appearance.box then
                    result.vectorPaints=true
                    if appearance.outline>0 or appearance.outlineY>0 or appearance.sx~=0 or appearance.sy~=0 then
                        local sx,sy=t.scale_x.value/100,t.scale_y.value/100
                        local ox,oy=math.max(1/sx,appearance.outline),math.max(1/sy,appearance.outlineY)
                        local bx,by=left+g.x-ox,top+row.ascent-g.ascent-oy
                        local bw,bh=(g.width+g.spacing)*sx+2*ox,g.height*sy+2*oy
                        if appearance.sx~=0 or appearance.sy~=0 then
                            box(shadows,g,appearance.shadow,bx+appearance.sx/sx,by+appearance.sy/sy,bw,bh)
                        end
                        if appearance.outline>0 or appearance.outlineY>0 then box(boxes,g,appearance.border,bx,by,bw,bh) end
                    end
                    g.prefix=g.prefix.."{\\bord0\\shad0}"
                end
                if g.drawing then
                    g.quad=plane(t,width,height,left+g.x,top+row.ascent-g.ascent,g.width,g.height,scale)
                    result.glyphs[#result.glyphs+1]=g
                elseif not g.measure:match("^%s+$") then
                    Ops.checkCancelled()
                    local shape=g.run and "" or g.font.text_to_shape(g.measure)
                    check((g.run or (shape and shape:match("%S"))) and g.width>0,"Could not get the outline for "..g.text..".")
                    result.glyphs[#result.glyphs+1]={text=g.text,shape=shape,run=g.run,run_text=g.measure,width=g.width,height=g.height,
                        prefix=g.prefix,paint=g.paint,quad=plane(t,width,height,left+g.x,top+row.ascent-g.ascent,g.width,g.height,scale)}
                end
            end
            top=top+row.height
        end
        if #shadows+#boxes>0 then
            for _,g in ipairs(boxes) do shadows[#shadows+1]=g end
            for _,g in ipairs(result.glyphs) do shadows[#shadows+1]=g end
            result.glyphs=shadows
        end
        check(#result.glyphs>0,"The line contains only spaces.")
        if whole then result.whole={width=width,height=height,an=an,quad=plane(t,width,height,0,0,width,height,scale)} end
        return result
    end

    local function snapshot(line)
        local data={}
        for _,k in ipairs(fields) do data[k]=line[k] end
        return data
    end

    local function positive(n)
        return type(n)=="number" and n>=1 and n<=2147483647 and n%1==0
    end

    local metadataFields={id=true,slot=true,part=true,original=true,count=true,state=true,total=true}
    local function metadata(extra)
        if extra[key]==nil then return end
        Json = Json or require("l0.dkjson.vendor.dkjson")
        check(type(extra[key])=="string","Invalid Warp metadata.")
        local r,ending,err=Json.decode(extra[key])
        check(not err and type(r)=="table" and not extra[key]:sub(ending):find("%S")
            and type(r.id)=="string" and r.id~=""
            and positive(r.slot) and positive(r.part),"Invalid or unsupported Warp metadata.")
        for field in pairs(r) do check(metadataFields[field],"Unsupported Warp metadata.") end
        return r
    end

    local function selection(subs,sel,restoring)
        local modern,raw=nil,{}
        for _,i in ipairs(sel) do
            local l=subs[i]
            check(l.class=="dialogue","Select the sign's subtitle events.")
            local r=metadata(l.extra or {})
            if r then
                check(not modern or modern==r.id,"Open one Warp sign at a time.")
                modern=r.id
            else
                check(not l.comment,"Select uncommented dialogue lines.")
                raw[#raw+1]={index=i,line=l,indices={i}}
            end
        end
        check(not restoring or modern,"Select a Warp sign to restore.")
        check(not modern or #raw==0,"Select the Warp sign on its own to edit it again.")
        local originals,state,total={},nil,nil
        if modern then
            for i=1,#subs do
                local l=subs[i]
                local ok,r=pcall(metadata,l.extra or {})
                if ok and r then
                    if r.id==modern then
                        local entry=originals[r.slot] or {indices={}}
                        originals[r.slot]=entry
                        check(not entry.indices[r.part],"More than one copy of the sign has the same ID.")
                        entry.indices[r.part]=i
                        if r.part==1 then
                            check(type(r.original)=="table" and type(r.original.text)=="string" and type(r.original.style)=="string"
                                and type(r.original.start_time)=="number" and type(r.original.end_time)=="number"
                                and (r.original.extra==nil or type(r.original.extra)=="table") and positive(r.count),"The original sign data is missing.")
                            entry.index,entry.line,entry.count=i,Ops.deepCopy(l),r.count
                            entry.original=r.original
                            for _,k in ipairs(fields) do entry.line[k]=r.original[k] end
                            entry.line.extra=entry.line.extra or {}
                            if r.slot==1 then state,total=r.state,r.total end
                        end
                    end
                end
            end
        end
        if modern then
            check(positive(total) and total<=#subs and type(state)=="table","The first line of the sign is missing.")
            for slot in pairs(originals) do check(positive(slot) and slot<=total,"Invalid layer number.") end
            local animated=state.corner_pin and state.corner_pin.motion
            for i=1,total do
                local entry=originals[i]
                check(entry and entry.line and entry.count,"A sign layer is missing.")
                local count=0
                for part in pairs(entry.indices) do count=count+1; check(part<=entry.count,"Invalid piece number.") end
                check(count==entry.count,"Letters are missing from this sign. Undo their deletion before editing.")
                if not restoring then
                    local first=subs[entry.index]
                    for _,index in ipairs(entry.indices) do
                        local piece=subs[index]
                        for _,k in ipairs(fields) do
                            if k~="text" and k~="extra" and not (animated and (k=="start_time" or k=="end_time")) then
                                check(piece[k]==first[k],"Pieces of the same layer have different properties. Match them before editing the group.")
                                entry.line[k]=first[k]
                            end
                        end
                    end
                end
                raw[#raw+1]=entry
            end
        else
            table.sort(raw,function(a,b) return a.index<b.index end)
        end
        check(#raw>0,"Select the text and its layers.")
        return raw,state,modern
    end

    local function wholeParts(text)
        local start=1
        while text:sub(start,start)=="{" do
            local stop=text:find("}",start,true)
            if not stop then break end
            start=stop+1
        end
        return text:sub(1,start-1),text:sub(start)
    end

    local function renderText(line,l,item,scale)
        local g=check(item.whole and l.whole or l.glyphs[item.glyph],"Invalid glyph index.")
        local prefix=item.whole and line.text or g.prefix
        prefix=Ops.removeTagCalls(prefix,geometry):gsub("{}","")
        local clip=item.hidden and "\\clip(0,0,0,0)" or ""
        if item.original_clip and l.originalClip and not item.hidden then
            clip=l.originalClip
        elseif item.clip and not item.hidden then
            clip= item.clip=="" and "\\clip(0,0,0,0)" or ((item.inverse and "\\iclip(4," or "\\clip(4,")..item.clip..")")
        end
        if item.whole then
            local group=(item.tags or encodeQuad(item.quad,g.width,g.height,g.an,scale,item.org))..clip
            local before,after=wholeParts(prefix)
            return before.."{"..group.."}"..after
        end
        prefix=Ops.removeTagCalls(prefix,{fsp=true}):gsub("{}","")
        if item.path then
            return prefix.."{\\an7\\pos(0,0)\\frz0\\frx0\\fry0\\fax0\\fay0\\fscx100\\fscy100\\fsp0"..clip.."\\p4}"..item.path
        end
        if item.hidden then return prefix.."{"..clip.."}"..(l.drawing and "{\\p1}m 0 0 l 1 0 1 1" or g.text) end
        return prefix.."{"..(item.tags or encodeQuad(item.quad,g.width,g.height,7,scale,item.org)).."\\fsp0"..clip.."}"..g.text
    end

    local function appendPieces(plans,entries,layouts,lines,scale,a,b)
        check(type(lines)=="table" and #lines==#entries,"Warp returned an incomplete result.")
        for i,entry in ipairs(entries) do
            local start=math.max(a or entry.line.start_time,entry.line.start_time)
            local finish=math.min(b or entry.line.end_time,entry.line.end_time)
            if start<finish or not a then
                local pieces=lines[i]
                check(type(pieces)=="table" and #pieces>0,"The result is missing glyphs or layers.")
                local out=plans[i] or {}
                local nextGlyph=1
                for _,item in ipairs(pieces) do
                    if item.whole then
                        check(#pieces==1,"The result contains duplicate pieces for this layer.")
                        nextGlyph=#layouts[i].glyphs+1
                    else
                        local last=item.last_glyph or item.glyph
                        check(item.glyph==nextGlyph and type(last)=="number" and last%1==0 and last>=item.glyph,
                            "The glyph order changed.")
                        nextGlyph=last+1
                    end
                    local l=Ops.deepCopy(entry.line)
                    l.start_time,l.end_time=start,finish
                    l.text=renderText(l,layouts[i],item,scale)
                    out[#out+1]=l
                end
                check(nextGlyph==#layouts[i].glyphs+1,"The result is missing glyphs from the layer.")
                plans[i]=out
            end
        end
    end

    local function mark(plans,entries,state,id)
        check(type(state)=="table","The sign state is missing.")
        for i,entry in ipairs(entries) do
            local out=check(plans[i],"The track does not cover one of the layers.")
            for j,l in ipairs(out) do
                l.extra=l.extra or {}
                local fold=l.extra._aegi_folddata
                if fold then
                    local side=fold:match("^(%d);")
                    if (side=="0" and j~=1) or (side=="1" and j~=#out) then l.extra._aegi_folddata=nil end
                end
                local r={id=id,slot=i,part=j}
                if j==1 then
                    r.original,r.count=entry.original or snapshot(entry.line),#out
                    if i==1 then r.state,r.total=state,#entries end
                end
                l.extra[key]=Json.encode(r)
            end
        end
        return plans
    end

    local function prepare(entries,layouts,result,id,scale)
        local plans={}
        appendPieces(plans,entries,layouts,result.lines,scale)
        return mark(plans,entries,result.state,id)
    end

    local function replace(subs,entries,plans)
        local actions={}
        for i,entry in ipairs(entries) do
            for _,index in pairs(entry.indices) do
                actions[#actions+1]={index=index,output=index==entry.index and plans[i] or nil}
            end
        end
        table.sort(actions,function(a,b) return a.index>b.index end)
        Ops.transaction(subs,"Warp",function()
            for _,a in ipairs(actions) do
                if a.output then
                    subs[a.index]=a.output[1]
                    for j=#a.output,2,-1 do subs.insert(a.index+1,a.output[j]) end
                else subs.delete(a.index) end
            end
        end)
        local selected,offset={},0
        for i=#actions,1,-1 do
            local a=actions[i]
            if a.output then for j=1,#a.output do selected[#selected+1]=a.index+offset+j-1 end end
            offset=offset+(a.output and #a.output or 0)-1
        end
        return selected
    end

    local function assHeader(subs)
        local header,styles={"[Script Info]"},{"[V4+ Styles]","Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding"}
        for i=1,#subs do
            local l=subs[i]
            if l.class=="info" then header[#header+1]=l.raw
            elseif l.class=="style" then styles[#styles+1]=l.raw end
        end
        return table.concat(header,"\n").."\n"..table.concat(styles,"\n").."\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
    end

    local function eventFields(l)
        local function time(ms)
            local cs=math.floor(ms/10)
            return ("%d:%02d:%02d.%02d"):format(math.floor(cs/360000),math.floor(cs/6000)%60,math.floor(cs/100)%60,cs%100)
        end
        return ("Dialogue: %d,%s,%s,%s,%s,%d,%d,%d,%s,"):format(l.layer,time(l.start_time),time(l.end_time),
            l.style,l.actor or "",l.margin_l,l.margin_r,l.margin_t,l.effect or "")
    end

    local function scene(subs,sel)
        dependencies()
        local entries,state=selection(subs,sel)
        local ctx=Context.fromSubtitles(subs)
        local _,videoHeight=aegisub.video_size()
        local scale=Context.layoutScale({}, {meta=ctx.meta},videoHeight)
        local layouts={}
        for i,entry in ipairs(entries) do
            aegisub.progress.task(("Preparing layer %d of %d"):format(i,#entries))
            local ok,l=pcall(layout,entry.line,ctx,scale)
            check(ok,"Line "..entry.index.." · "..tostring(not ok and l or ""))
            layouts[i]=l
        end
        return entries,state,ctx,scale,layouts
    end

    local function motionRecord(path,ctx)
        local engine=require("kite.MotionEngine")
        local f=check(io.open(path,"rb"),"Could not open the motion track.")
        local text=f:read("*a")
        f:close()
        local r=decode(text)
        check(r.version==1 and type(r.count)=="number" and r.count%1==0 and r.count>=2 and r.count<=5000 and
            type(r.reference)=="number" and r.reference%1==0 and r.reference>=0 and r.reference<r.count and
            type(r.start_frame)=="number" and r.start_frame%1==0 and r.start_frame>=0 and
            type(r.pts_ms)=="table" and #r.pts_ms==r.count and type(r.ae)=="string","The motion track is incomplete.")
        local track,err=engine.ParseInput(r.ae)
        check(track and (track.kind=="transform" or track.kind=="perspective") and #track.samples==r.count and
            not track.has_interpolation and not track.has_ambiguous_rotation,err or "The track has gaps.")
        local res={x=ctx.meta.PlayResX,y=ctx.meta.PlayResY}
        track=engine.ScaleTrackCoordinates(track,res,{scale_to_script=true,use_source_meta=true,source_width=r.width,source_height=r.height})
        local motion={name=r.name,edges={},quads={}}
        local ref=track.samples[r.reference+1]
        local rect={{0,0},{res.x,0},{res.x,res.y},{0,res.y}}
        local exact,centers,starts,midpoints=true,true,r.model==nil,r.model==nil
        for i,sample in ipairs(track.samples) do
            local frame=r.start_frame+i-1
            local a,b=aegisub.ms_from_frame(frame),aegisub.ms_from_frame(frame+1)
            local stamp=r.pts_ms[i]
            check(a and b and b>a and type(stamp)=="number" and (i==1 or stamp>r.pts_ms[i-1]),
                "The track's frame times do not match the open video.")
            exact=exact and math.abs(M.frameTime(frame)-stamp)<=1
            centers=centers and math.abs((a+b)/2-stamp)<=1
            starts=starts and math.abs(a-stamp)<=1
            midpoints=midpoints and a-1<=stamp and stamp<=b+1 and (i==1 or math.abs((r.pts_ms[i-1]+stamp)/2-a)<=1)
            check(exact or centers or starts or midpoints,
                "The track's frame times do not match the open video.")
            motion.edges[i],motion.edges[i+1]=a,b
            local q={}
            for n,p in ipairs(rect) do
                if track.kind=="perspective" then q[n]={sample.quad[n].x,sample.quad[n].y}
                else
                    local x,y,message=engine.TransformPoint(p[1],p[2],sample,ref)
                    check(x and y,message or "Invalid motion transform.")
                    q[n]={x,y}
                end
            end
            motion.quads[i]=q
        end
        motion.reference=motion.quads[r.reference+1]
        return motion
    end

    local function motionPlans(entries,layouts,motion,request,call,result,id,scale)
        local pin=result.state.corner_pin
        local edges=motion.edges
        check(#motion.quads>=2 and #edges==#motion.quads+1,"The motion samples are incomplete.")
        for _,e in ipairs(entries) do
            check(e.line.start_time<edges[#edges] and e.line.end_time>edges[1],"The track falls outside the sign's time range.")
        end
        local plans={}
        appendPieces(plans,entries,layouts,result.lines,scale,-math.huge,edges[1])
        request.frame,request.preview,request.interactive=nil,nil,false
        request.source,request.target,request.mesh,request.pose,request.clips,request.solid=pin.source,pin.target,pin.mesh,pin.pose,pin.clips,pin.solid
        local i=1
        while i<=#motion.quads do
            Ops.checkCancelled()
            local quads={}
            for j=i,math.min(i+127,#motion.quads) do quads[#quads+1]=motion.quads[j] end
            request.samples={reference=motion.reference,quads=quads}
            local batch=call(request)
            check(batch and type(batch.frames)=="table" and #batch.frames>=1 and #batch.frames<=#quads,"The result is missing frames.")
            for _,lines in ipairs(batch.frames) do
                appendPieces(plans,entries,layouts,lines,scale,edges[i],edges[i+1])
                i=i+1
            end
            aegisub.progress.set(100*(i-1)/#motion.quads)
        end
        appendPieces(plans,entries,layouts,result.lines,scale,edges[#edges],math.huge)
        pin.motion=motion
        return mark(plans,entries,result.state,id)
    end

    local function nativeScene(subs,sel,active,entries,state,ctx,scale,layouts,motion,startSolid)
        local binary=check(M.nativeBinary("warp"),M.missing("warp"))
        local layers,slots,nextSlot={},{},0
        local left,top,right,bottom=math.huge,math.huge,-math.huge,-math.huge
        for i,l in ipairs(layouts) do
            local w=l.whole
            if not w then
                local x,y,r,b=math.huge,math.huge,-math.huge,-math.huge
                for _,g in ipairs(l.glyphs) do
                    for _,p in ipairs(g.quad) do
                        x,y=math.min(x,p[1]),math.min(y,p[2])
                        r,b=math.max(r,p[1]),math.max(b,p[2])
                    end
                end
                w={quad={{x,y},{r,y},{r,b},{x,b}},width=r-x,height=b-y,an=7}
            end
            for _,p in ipairs(w.quad) do
                left,top=math.min(left,p[1]),math.min(top,p[2])
                right,bottom=math.max(right,p[1]),math.max(bottom,p[2])
            end
            local glyphs={}
            for _,g in ipairs(l.glyphs) do
                local hex=(g.paint.fill or ""):upper():match("H(%x+)")
                local bgr=("000000"..(hex or "FFFFFF")):sub(-6)
                local paint=Ops.removeTagCalls(Ops.removeTagCalls(g.prefix,geometry),{fsp=true}):gsub("{}","")
                glyphs[#glyphs+1]={quad=g.quad,width=g.width,height=g.height,paint=paint,text=g.text,run=g.run,run_text=g.run_text,shape={path=g.shape,factor=g.factor or 1},
                    color=tonumber(bgr:sub(5,6)..bgr:sub(3,4)..bgr:sub(1,2),16)}
            end
            local original=entries[i].line
            local before,after=wholeParts(Ops.removeTagCalls(original.text,geometry):gsub("{}",""))
            local name=l.drawing and ("drawing:"..i) or ("text:"..l.visible:gsub("%s+"," "):gsub("^ ",""):gsub(" $",""))
            if slots[name]==nil then slots[name]=nextSlot;nextSlot=nextSlot+1 end
            layers[i]={anchor=l.anchor,slot=slots[name],drawing=l.drawing or l.vectorPaints,quad=w.quad,width=w.width,height=w.height,align=w.an,glyphs=glyphs,clip=l.clip,outline_only=not l.whole,
                event={fields=eventFields(original),original=original.text,before=before,after=after}}
        end
        local pin=state and state.corner_pin
        local source=pin and pin.source or (#layers==1 and layers[1].quad or {{left,top},{right,top},{right,bottom},{left,bottom}})
        local request={source=source,start_solid=startSolid,target=pin and pin.target,mesh=pin and pin.mesh,pose=pin and pin.pose,clips=pin and pin.clips,solid=(pin and pin.solid) or (state and state.shape and state),layers=layers,scale=scale,
            resolution={tonumber(ctx.meta.PlayResX),tonumber(ctx.meta.PlayResY)}}
        local index
        if aegisub.video_size() then
            local props=aegisub.project_properties()
            index=props.video_position or aegisub.frame_from_ms(entries[1].line.start_time)
        end
        request.preview={header=assHeader(subs),ms=index and M.frameTime(index) or entries[1].line.start_time}
        local function call(q) return M.nativeCall(binary,{"warp"},q) end
        if motion then request.interactive=false end
        local result=M.native().withFrame(request.interactive~=false and index or nil,function(frame)
            request.frame=frame
            return call(request)
        end)
        if not result then return sel,active end
        local id=M.native().randomToken()
        motion=motion or pin and pin.motion
        local plans=motion and motionPlans(entries,layouts,motion,request,call,result,id,scale) or prepare(entries,layouts,result,id,scale)
        return replace(subs,entries,plans)
    end

    local function animate(subs,sel,active)
        local entries,state,ctx,scale,layouts=scene(subs,sel)
        local path=aegisub.dialog.open("Motion track","",aegisub.decode_path("?script"),"Motion (*.json)|*.json",false,true)
        if not path then return sel,active end
        return nativeScene(subs,sel,active,entries,state,ctx,scale,layouts,motionRecord(path,ctx))
    end

    local function cornerPin(subs,sel,active)
        return nativeScene(subs,sel,active,scene(subs,sel))
    end

    local function surfaces(subs,sel,active)
        local entries,state,ctx,scale,layouts=scene(subs,sel)
        return nativeScene(subs,sel,active,entries,state,ctx,scale,layouts,nil,true)
    end

    local function restore(subs,sel)
        dependencies()
        local entries=selection(subs,sel,true)
        local plans={}
        for i,e in ipairs(entries) do plans[i]={e.line} end
        return replace(subs,entries,plans)
    end

    local function isGroup(subs,sel)
        if #sel==0 then return false end
        for _,i in ipairs(sel) do
            local extra=subs[i].extra or {}
            local ok,group=pcall(metadata,extra)
            if not ok or not group then return false end
        end
        return true
    end

    M.warp = {
        {"Open editor","Edit a layered sign on a 3D surface.",cornerPin},
        {"Restore originals","Restore the original subtitle events.",restore,isGroup},
        {"Corner Pin","Position the four corners of one or more text layers.",cornerPin},
        {"3D surfaces","Edit faces, surfaces and mesh scenes.",surfaces},
        {"Apply motion track","Animate a sign with a saved motion track.",animate}
    }
end

M.version = "2.4.0"
return M
