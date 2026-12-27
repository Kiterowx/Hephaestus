local DependencyControl = require("l0.DependencyControl")
local depctrl = DependencyControl({
    name = "kite.PyBridge",
    version = "2.0.6",
    description = "Shared process, filesystem and project-media utilities for Kite macros",
    author = "Kiterow",
    url = "https://github.com/Kiterowx/Kite-Aegisub-Scripts",
    moduleName = "kite.PyBridge",
    feed = "https://raw.githubusercontent.com/Kiterowx/Kite-Aegisub-Scripts/main/DependencyControl.json",
    {
        {"kite.Core", version = "2.1.2", feed= "https://raw.githubusercontent.com/Kiterowx/Kite-Aegisub-Scripts/main/DependencyControl.json"},
        {"aka.command", version = "1.0.2", feed= "https://raw.githubusercontent.com/Akatmks/Akatsumekusa-Aegisub-Scripts/master/DependencyControl.json"},
    },
})
local Core, command = depctrl:requireModules()

local PyBridge = (function()
local moduleVersion = "2.0.6"
local PyBridge = { VERSION = moduleVersion, version = moduleVersion }
local unpack = table.unpack or unpack

local function safeRequire(name)
    local ok, value = pcall(require, name)
    if ok then return value end
    return nil
end

local lfs = safeRequire("lfs")
local ffi = safeRequire("ffi")


PyBridge.isWindows = package.config:sub(1, 1) == "\\"
PyBridge.separator = PyBridge.isWindows and "\\" or "/"
PyBridge.available = type(command.run_cmd_c) == "function" and type(command.p) == "function"

local nativeSleep
local nativeProcessExists
if ffi then
    if PyBridge.isWindows then
        pcall(ffi.cdef, "void Sleep(unsigned long dwMilliseconds);")
        pcall(ffi.cdef, [[
            void *OpenProcess(unsigned long desiredAccess, int inheritHandle, unsigned long processId);
            int GetExitCodeProcess(void *process, unsigned long *exitCode);
            int CloseHandle(void *object);
        ]])
        local ok, kernel32 = pcall(ffi.load, "kernel32")
        if ok and kernel32 then
            nativeSleep = function(milliseconds) kernel32.Sleep(milliseconds) end
            local processApiAvailable = pcall(function()
                return kernel32.OpenProcess, kernel32.GetExitCodeProcess, kernel32.CloseHandle
            end)
            if processApiAvailable then
                nativeProcessExists = function(pid)
                    local process = kernel32.OpenProcess(0x1000, 0, pid)
                    if process == nil or process == ffi.NULL then return false end
                    local exitCode = ffi.new("unsigned long[1]")
                    local queried = kernel32.GetExitCodeProcess(process, exitCode) ~= 0
                    kernel32.CloseHandle(process)
                    return queried and tonumber(exitCode[0]) == 259
                end
            end
        end
    else
        pcall(ffi.cdef, "int usleep(unsigned int usec);")
        nativeSleep = function(milliseconds) ffi.C.usleep(milliseconds * 1000) end
    end
end

local counter = 0
local clockSubsecondScale = 1000000

local function pack(...)
    return { n = select("#", ...), ... }
end

local trim = Core.trim

local decodedPath = Core.LineOps.decodedPath
local joinPath = Core.LineOps.joinPath
local parentPath = Core.LineOps.parentPath

if ffi and not PyBridge.isWindows then
    ffi.cdef[[
        char *kite_realpath(const char *, char *) __asm__("realpath");
        void kite_free(void *) __asm__("free");
    ]]
end

function PyBridge.realPath(path)
    if PyBridge.isWindows or not ffi or type(path)~="string" or path:find("\0",1,true) then return end
    local canonical = ffi.C.kite_realpath(path, nil)
    if canonical == nil then return end
    local value = ffi.string(canonical)
    ffi.C.kite_free(canonical)
    return value
end

local function fileExists(path)
    if type(path) ~= "string" or trim(path) == "" then return false end
    if lfs then
        local mode = lfs.attributes(path, "mode")
        if mode then return mode == "file" end
    end
    local handle = io.open(path, "rb")
    if not handle then return false end
    local readOk, _, readMessage = pcall(handle.read, handle, 1)
    pcall(handle.close, handle)
    return readOk and readMessage == nil
end

local function directoryExists(path)
    if type(path) ~= "string" or trim(path) == "" then return false end
    if lfs then
        return lfs.attributes(path, "mode") == "directory"
    end
    local ok, _, code = os.rename(path, path)
    if not ok and code ~= 13 then return false end
    local probe = io.open(path, "rb")
    if not probe then return true end
    local readable, _, readMessage = pcall(probe.read, probe, 1)
    pcall(probe.close, probe)
    return not readable or readMessage ~= nil
end
local function readFile(path, limit)
    if type(path) ~= "string" or trim(path) == "" then return nil, "file path is empty" end
    local handle, message = io.open(path, "rb")
    if not handle then return nil, message end
    local called, data, readMessage = pcall(handle.read, handle, limit or "*a")
    pcall(handle.close, handle)
    if not called then return nil, data end
    if data == nil then return nil, readMessage end
    return data
end

local function fileSize(path)
    if type(path) ~= "string" or trim(path) == "" then return nil end
    local handle = io.open(path, "rb")
    if not handle then return nil end
    local called, size = pcall(handle.seek, handle, "end")
    pcall(handle.close, handle)
    return called and size or nil
end

local function uniqueSuffix()
    counter = counter + 1
    return string.format("%d.%d.%d", os.time(), counter,
        math.floor(os.clock() * clockSubsecondScale) % clockSubsecondScale)
end

local function removeFile(path)
    if path == nil or path == "" then return true end
    if type(path) ~= "string" then return false, "file path must be a string" end
    if not fileExists(path) then return true end
    local ok, message = os.remove(path)
    return ok and true or false, message
end

local function ensureDir(path)
    if type(path) ~= "string" then return false, "directory path must be a string" end
    if trim(path) == "" then return false, "directory path is empty" end
    if directoryExists(path) then return true end
    if not lfs then return false, "lfs is required to create directories" end
    local wasUnc = PyBridge.isWindows and path:match("^[/\\][/\\]") ~= nil
    local separators = PyBridge.isWindows and "[/\\]+" or "/+"
    local normalized = path:gsub(separators, PyBridge.separator)
    local isWindowsRoot = PyBridge.isWindows and normalized:match("^[A-Za-z]:\\$") ~= nil
    if normalized ~= "/" and normalized ~= "\\" and not isWindowsRoot then
        normalized = normalized:gsub(separators .. "$", "")
    end
    if wasUnc and normalized:sub(1, 2) ~= "\\\\" then normalized = "\\" .. normalized end
    local root = ""
    local remainder = normalized
    if PyBridge.isWindows then
        local drive = normalized:match("^([A-Za-z]:)\\")
        if normalized:match("^[A-Za-z]:[^\\]") then
            return false, "drive-relative paths are not supported"
        elseif normalized:sub(1, 2) == "\\\\" then
            local tail = normalized:sub(3)
            local first = tail:find("\\", 1, true)
            local second = first and tail:find("\\", first + 1, true) or nil
            local server = first and tail:sub(1, first - 1) or nil
            local share = first and (second and tail:sub(first + 1, second - 1) or tail:sub(first + 1)) or nil
            if not server or server == "" or not share or share == "" then
                return false, "UNC paths require a server and share"
            end
            root = "\\\\" .. server .. "\\" .. share
            remainder = second and tail:sub(second + 1) or ""
        elseif drive then
            root = drive .. PyBridge.separator
            remainder = normalized:sub(#drive + 1):gsub("^[/\\]+", "")
        elseif normalized:sub(1, 1) == "\\" then
            root = "\\"
            remainder = normalized:sub(2)
        end
    elseif normalized:sub(1, 1) == "/" then
        root = "/"
        remainder = normalized:sub(2)
    end
    local current = root
    for part in remainder:gmatch(PyBridge.isWindows and "[^/\\]+" or "[^/]+") do
        if part ~= "." and part ~= "" then
            if part == ".." then return false, "parent traversal is not allowed" end
            current = current == "" and part or joinPath(current, part)
            if not directoryExists(current) then
                local ok, message = lfs.mkdir(current)
                if not ok and not directoryExists(current) then return false, message end
            end
        end
    end
    if directoryExists(path) or directoryExists(normalized) then return true end
    return false, "directory was not created"
end

local function replaceFile(source, target)
    if type(source) ~= "string" or type(target) ~= "string" or trim(source) == "" or trim(target) == "" then
        return false, "source and target are required"
    end
    if not PyBridge.isWindows then return os.rename(source, target) end
    local backup = target .. ".backup." .. uniqueSuffix()
    local hadTarget = fileExists(target)
    if hadTarget then
        local ok, message = os.rename(target, backup)
        if not ok then return false, message end
    end
    local ok, message = os.rename(source, target)
    if not ok then
        if hadTarget then
            local restored, restoreMessage = os.rename(backup, target)
            if not restored then
                return false, tostring(message or "replacement failed") .. "; backup retained at " .. backup
                    .. ": " .. tostring(restoreMessage or "restore failed")
            end
        end
        return false, message
    end
    if hadTarget then removeFile(backup) end
    return true
end

local writableDirectory

local function flushAndClose(handle, flush)
    local flushOk, flushResult, flushMessage = true, true, nil
    if flush then
        flushOk, flushResult, flushMessage = pcall(handle.flush, handle)
        flushOk = flushOk and flushResult ~= nil and flushResult ~= false
    end
    local closeOk, closeResult, closeMessage = pcall(handle.close, handle)
    closeOk = closeOk and closeResult ~= nil and closeResult ~= false
    if not flushOk or not closeOk then
        return false, flushMessage or closeMessage or flushResult or closeResult or "file finalization failed"
    end
    return true
end

local function withAtomicFile(path, callback)
    if type(path) ~= "string" or trim(path) == "" then return false, "target path is empty" end
    if type(callback) ~= "function" then return false, "writer callback is required" end
    local parent = parentPath(path)
    if parent and parent ~= "" then
        local ok, message = writableDirectory(parent)
        if not ok then return false, message end
    end
    local temporary = path .. ".temporary." .. uniqueSuffix()
    local handle, message = io.open(temporary, "wb")
    if not handle then return false, message end
    local packed = pack(pcall(callback, handle, temporary))
    local finalized, finalMessage = flushAndClose(handle, true)
    if not packed[1] then
        removeFile(temporary)
        return false, packed[2]
    end
    if packed[2] == false then
        removeFile(temporary)
        return false, packed[3]
    end
    if not finalized then
        removeFile(temporary)
        return false, finalMessage
    end
    local replaced, replaceMessage = replaceFile(temporary, path)
    if not replaced then removeFile(temporary) end
    if not replaced then return false, replaceMessage end
    return true, unpack(packed, 2, packed.n)
end

local function writeFile(path, data)
    return withAtomicFile(path,function(handle)
        local written, message = handle:write(data or "")
        if not written then return false, message end
    end)
end

local function quote(value)
    return command.p(tostring(value or ""))
end

local function program(value, fallback)
    value = trim(value)
    if value == "" then value = tostring(fallback or "python") end
    if not value:match("^[%w_.+%-]+$") then return quote(value) end
    return value
end

local function raw(value)
    return { __kite_raw = true, value = tostring(value or "") }
end

local function argument(value)
    if type(value) == "table" and value.__kite_raw then return tostring(value.value or "") end
    return quote(value)
end

local function commandLine(executable, arguments)
    local parts = {program(executable)}
    if type(arguments) == "string" then
        if trim(arguments) ~= "" then parts[#parts + 1] = arguments end
    elseif type(arguments) == "table" then
        for _, value in ipairs(arguments) do parts[#parts + 1] = argument(value) end
    elseif arguments ~= nil then
        parts[#parts + 1] = argument(arguments)
    end
    return table.concat(parts, " ")
end

local function encodePowerShell(text)
    local bytes, at = {}, 1
    local function word(value)
        bytes[#bytes + 1], bytes[#bytes + 2] = value % 256, math.floor(value / 256)
    end
    while at <= #text do
        local first = text:byte(at)
        local count = first < 128 and 1 or first < 224 and 2 or first < 240 and 3 or 4
        local value = count == 1 and first or first % (2 ^ (7 - count))
        for offset = 1, count - 1 do value = value * 64 + text:byte(at + offset) % 64 end
        if value >= 65536 then
            value = value - 65536
            word(55296 + math.floor(value / 1024)); word(56320 + value % 1024)
        else word(value) end
        at = at + count
    end
    local alphabet, output = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/", {}
    for index = 1, #bytes, 3 do
        local value = bytes[index] * 65536 + (bytes[index + 1] or 0) * 256 + (bytes[index + 2] or 0)
        for digit = 1, 4 do
            local code = math.floor(value / (64 ^ (4 - digit))) % 64
            output[#output + 1] = index + digit - 2 > #bytes and "=" or alphabet:sub(code + 1, code + 1)
        end
    end
    return table.concat(output)
end

local function run(commandText, quiet)
    if not PyBridge.available then return false, "aka.command is required to run commands", nil end
    commandText = tostring(commandText or "")
    if trim(commandText) == "" then return false, "command is empty", nil end
    local runner, invocation = command.run_cmd_c, commandText
    if PyBridge.isWindows and type(command.run_cmd) == "function" and type(command.c) == "function" then

        local script = command.c(commandText):match('^powershell %-Command "(.*)"$')
        if script then
            runner = command.run_cmd
            invocation = "powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -EncodedCommand " .. encodePowerShell(script)
        end
    end
    local ok, output, status, reason, exitCode = pcall(runner, invocation, quiet ~= false)
    if not ok then return false, tostring(output), nil end
    if status == true then return true, tostring(output or ""), tonumber(exitCode) or 0 end
    local ending = reason == "exit" and ("exit code " .. tostring(exitCode)) or (tostring(reason or "failure") .. " " .. tostring(exitCode or ""))
    return false, ending .. (output and output ~= "" and ("\n" .. tostring(output)) or ""), tonumber(exitCode)
end

local function sleep(milliseconds)
    milliseconds = math.max(1, math.min(60000, math.floor(tonumber(milliseconds) or 100)))
    if nativeSleep then
        local ok = pcall(nativeSleep, milliseconds)
        if ok then return true end
    end
    if PyBridge.isWindows then
        local ok, message = run("Start-Sleep -Milliseconds " .. tostring(milliseconds), true)
        return ok, message
    end
    local seconds = string.format("%.3f", milliseconds / 1000)
    local ok, _, code = os.execute("sleep " .. seconds)
    return ok == true or ok == 0 or code == 0
end

local function chain(...)
    local parts = {}
    local values = pack(...)
    for index = 1, values.n do
        local value = values[index]
        if trim(value) ~= "" then parts[#parts + 1] = tostring(value) end
    end
    return table.concat(parts, "\n")
end

writableDirectory = function(path)
    if type(path) ~= "string" or trim(path) == "" then return nil, "directory path is empty" end

    local function probe()
        local probePath = joinPath(path, ".kite-temp-probe-" .. uniqueSuffix())
        local handle, openMessage = io.open(probePath, "wb")
        if not handle then return nil, openMessage end
        local wrote, writeMessage = handle:write("")
        local closed, closeMessage = handle:close()
        if not wrote or closed == false then
            removeFile(probePath)
            return nil, writeMessage or closeMessage
        end
        local removed, removeMessage = os.remove(probePath)
        if not removed then return nil, removeMessage end
        return path
    end

    local usable, message = probe()
    if usable then return usable end
    local created, createMessage = ensureDir(path)
    if not created then return nil, createMessage or message end
    usable, message = probe()
    if usable then return usable end
    return nil, message or "directory is not writable"
end

local function tempRoot()
    local candidates = {}
    local seen = {}
    local function addCandidate(path)
        path = trim(path)
        if path ~= "" and not seen[path] then
            seen[path] = true
            candidates[#candidates + 1] = path
        end
    end

    addCandidate(decodedPath("?temp"))
    if not PyBridge.isWindows then addCandidate(os.getenv("TMPDIR")) end
    addCandidate(os.getenv("TEMP"))
    addCandidate(os.getenv("TMP"))
    if not PyBridge.isWindows then addCandidate("/tmp") end
    local user = decodedPath("?user")
    if user then
        addCandidate(joinPath(user, "temp"))
        addCandidate(user)
    end

    local failures = {}
    for _, candidate in ipairs(candidates) do
        local root, message = writableDirectory(candidate)
        if root then return root end
        failures[#failures + 1] = candidate .. ": " .. tostring(message or "unavailable")
    end
    return nil, #failures > 0 and table.concat(failures, "\n") or "no temporary directory candidates were resolved"
end

local function tempPaths(prefix, names)
    local root, message = tempRoot()
    if not root then return nil, message or "temporary directory is unavailable" end
    local stem = string.format("%s_%s", tostring(prefix or "kite"):gsub("[^%w_.-]", "_"), uniqueSuffix())
    local paths = {}
    for key, suffix in pairs(type(names) == "table" and names or {}) do
        paths[key] = joinPath(root, stem .. tostring(suffix or ""))
    end
    return paths
end

local function cleanup(paths)
    local failures = {}
    for _, path in pairs(type(paths) == "table" and paths or {}) do
        local ok, message = removeFile(path)
        if not ok then failures[#failures + 1] = tostring(message or path) end
    end
    return #failures == 0, table.concat(failures, "\n")
end

local function resolvePython(configured, virtualEnvironment)
    configured = trim(configured)
    if configured ~= "" then return configured end
    if trim(virtualEnvironment) ~= "" then
        local candidate = joinPath(virtualEnvironment, PyBridge.isWindows and "Scripts\\python.exe" or "bin/python")
        if fileExists(candidate) then return candidate end
    end
    return PyBridge.isWindows and "python" or "python3"
end

local function installCommand(python, source)
    if trim(source) == "" then return nil, "package source is required" end
    local executable = program(python, PyBridge.isWindows and "python" or "python3")
    return chain(
        executable .. " -m ensurepip",
        executable .. " -m pip install --upgrade pip setuptools wheel",
        executable .. " -m pip install --upgrade " .. quote(source)
    )
end

local function validModuleName(name)
    name = tostring(name or "")
    return name:match("^[A-Za-z_][A-Za-z0-9_%.]*$") ~= nil and not name:find("..", 1, true) and name:sub(-1) ~= "."
end

local function moduleCommand(python, moduleName, arguments)
    if not validModuleName(moduleName) then return nil, "invalid Python module name" end
    local executable = program(python, PyBridge.isWindows and "python" or "python3")
    if type(arguments) == "table" then
        local parts = {executable, "-m", moduleName}
        for _, value in ipairs(arguments) do parts[#parts + 1] = argument(value) end
        return table.concat(parts, " ")
    end
    return executable .. " -m " .. moduleName .. (trim(arguments) ~= "" and (" " .. tostring(arguments)) or "")
end

local function runModule(python, moduleName, arguments, quiet)
    local text, message = moduleCommand(python, moduleName, arguments)
    if not text then return false, message end
    return run(text, quiet)
end

local function scriptCommand(path)
    path = tostring(path or "")
    if trim(path) == "" then return nil, "script path is required" end
    local suffix = path:lower():match("(%.[^./\\]+)$") or ""
    if PyBridge.isWindows then
        if suffix == ".ps1" then return "powershell -NoProfile -ExecutionPolicy Bypass -File " .. quote(path) end
        if suffix == ".bat" or suffix == ".cmd" then return "cmd.exe /d /s /c " .. quote('"' .. path .. '"') end
        return program(path)
    end
    return "sh " .. quote(path)
end

local function runScript(path, quiet)
    local text, message = scriptCommand(path)
    if not text then return false, message end
    return run(text, quiet)
end

local function runDetachedScript(path)
    local text, message = scriptCommand(path)
    if not text then return false, message end
    if PyBridge.isWindows then
        return run("Start-Process -WindowStyle Hidden -FilePath 'powershell' -ArgumentList " .. quote("-NoProfile -Command " .. text), true)
    end
    return run(text .. " >/dev/null 2>&1 &", true)
end

local function startDetachedScript(path)
    path = tostring(path or "")
    if trim(path) == "" then return false, "script path is required" end
    if not fileExists(path) then return false, "script was not found: " .. path end
    local launch
    if PyBridge.isWindows then
        local arguments = '-NoProfile -ExecutionPolicy Bypass -File "' .. path .. '"'
        launch = "Start-Process -WindowStyle Hidden -FilePath 'powershell.exe' -ArgumentList "
            .. quote(arguments) .. " -PassThru | Select-Object -ExpandProperty Id"
    else
        local text, message = scriptCommand(path)
        if not text then return false, message end
        launch = "sh -c " .. quote(text .. " >/dev/null 2>&1 & echo $!")
    end
    local ok, output = run(launch, true)
    if not ok then return false, output end
    local pid = tonumber(tostring(output or ""):match("(%d+)"))
    if not pid or pid < 1 then return false, "detached process did not report a PID" end
    return true, pid
end

local function processExists(pid)
    pid = tonumber(pid)
    if not pid or pid < 1 or pid ~= math.floor(pid) then return false end
    if nativeProcessExists then return nativeProcessExists(pid) end
    if PyBridge.isWindows then
        local script = "if (Get-Process -Id " .. tostring(pid)
            .. " -ErrorAction SilentlyContinue) { [Console]::Out.Write('" .. tostring(pid) .. "') }"
        local _, output = run("powershell.exe -NoProfile -Command " .. quote(script), true)
        return tonumber(tostring(output or ""):match("(%d+)")) == pid
    end
    local ok = os.execute("kill -0 " .. tostring(pid) .. " >/dev/null 2>&1")
    return ok == true or ok == 0
end

local processPollMs = 100
local processExitGracePolls = 30
local processAliveCheckPolls = 10
local processMissingExitPolls = 5
local processOutputLimit = 4 * 1024 * 1024
local processExitBytes = 64
local cancelledExitCode = 130

local function powerShellLiteral(value)
    return "'" .. tostring(value or ""):gsub("'", "''") .. "'"
end

local function quoteProcessArgument(value)
    value = tostring(value or "")
    if value == "" then return '\"\"' end
    if not value:find('[%s\"]') then return value end
    local quoted, slashes = {'"'}, 0
    for index = 1, #value do
        local character = value:sub(index, index)
        if character == "\\" then
            slashes = slashes + 1
        elseif character == '"' then
            quoted[#quoted + 1] = string.rep("\\", slashes * 2 + 1) .. '"'
            slashes = 0
        else
            quoted[#quoted + 1] = string.rep("\\", slashes) .. character
            slashes = 0
        end
    end
    quoted[#quoted + 1] = string.rep("\\", slashes * 2) .. '"'
    return table.concat(quoted)
end

local function buildProcessScript(commandSpec, paths)
    local arguments = {}
    for _, value in ipairs(commandSpec.args or {}) do arguments[#arguments + 1] = quoteProcessArgument(value) end
    local variables = {
        executable = powerShellLiteral(commandSpec.executable),
        cooperative = commandSpec.cooperativeCancel and "$true" or "$false",
        arguments = powerShellLiteral(table.concat(arguments, " ")),
        cancel = powerShellLiteral(paths.cancel), stdout = powerShellLiteral(paths.stdout),
        stderr = powerShellLiteral(paths.stderr), exit = powerShellLiteral(paths.exit),
        poll = tostring(processPollMs), cancelledCode = tostring(cancelledExitCode),
    }
    local script = [=[$ErrorActionPreference = 'Stop'
$process = $null
$stdout = ''
$stderr = ''
$exitCode = -1
$cancelled = $false
try {
  $startInfo = New-Object System.Diagnostics.ProcessStartInfo
  $startInfo.FileName = @{executable}
  $startInfo.Arguments = @{arguments}
  $startInfo.UseShellExecute = $false
  $startInfo.CreateNoWindow = $true
  $startInfo.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
  $startInfo.RedirectStandardOutput = $true
  $startInfo.RedirectStandardError = $true
  if (@{cooperative}) { $startInfo.EnvironmentVariables['KITE_PROCESS_CANCEL'] = @{cancel} }
  $process = New-Object System.Diagnostics.Process
  $process.StartInfo = $startInfo
  if (-not $process.Start()) { throw 'The process could not be started.' }
  $stdoutTask = $process.StandardOutput.ReadToEndAsync()
  $stderrTask = $process.StandardError.ReadToEndAsync()
  while (-not $process.HasExited) {
    if (Test-Path -LiteralPath @{cancel}) {
      $cancelled = $true
      if (-not @{cooperative}) {
        try { $process.Kill() } catch {}
        break
      }
    }
    Start-Sleep -Milliseconds @{poll}
  }
  $process.WaitForExit()
  if (-not $cancelled -or $stdoutTask.Wait(500)) { $stdout = $stdoutTask.Result }
  if (-not $cancelled -or $stderrTask.Wait(500)) { $stderr = $stderrTask.Result }
  $exitCode = if ($cancelled) { @{cancelledCode} } else { $process.ExitCode }
} catch {
  $stderr = ($stderr + "`r`n" + $_.Exception.ToString()).Trim()
  if ($process -and -not $process.HasExited) { try { $process.Kill() } catch {} }
} finally {
  [System.IO.File]::WriteAllText(@{stdout}, [string]$stdout)
  [System.IO.File]::WriteAllText(@{stderr}, [string]$stderr)
  [System.IO.File]::WriteAllText(@{exit}, [string]$exitCode)
}
]=]
    return "\239\187\191" .. script:gsub("@{(%w+)}", function(key) return assert(variables[key]) end)
end

local function processCancelled()
    if not aegisub or not aegisub.progress or not aegisub.progress.is_cancelled then return false end
    local ok, value = pcall(aegisub.progress.is_cancelled)
    return ok and value == true
end

local function waitForProcess(pid, paths)
    local cancellationWritten, poll = false, 0
    while not PyBridge.fileExists(paths.exit) do
        poll = poll + 1
        if processCancelled() and not cancellationWritten then
            cancellationWritten = PyBridge.writeFile(paths.cancel, "cancel") == true
        end
        if poll % processAliveCheckPolls == 0 and not PyBridge.processExists(pid) then
            for _ = 1, processMissingExitPolls do
                if PyBridge.fileExists(paths.exit) then break end
                PyBridge.sleep(processPollMs)
            end
            if not PyBridge.fileExists(paths.exit) then break end
        end
        PyBridge.sleep(processPollMs)
    end
    for _ = 1, processExitGracePolls do
        if not PyBridge.processExists(pid) then break end
        PyBridge.sleep(processPollMs)
    end
    return cancellationWritten
end

local function windowsRunner()
    if not ffi or ffi.os ~= "Windows" then return nil end
    if not pcall(ffi.typeof, "KiteMediaStartup") then
        ffi.cdef[[
            typedef struct {uint32_t size; void *descriptor; int inherit;} KiteMediaSecurity;
            typedef struct {
                uint32_t size; wchar_t *reserved, *desktop, *title;
                uint32_t x,y,width,height,columns,rows,fill,flags;
                uint16_t show,reservedSize; uint8_t *reservedData;
                void *input,*output,*errors,*attributes;
            } KiteMediaStartup;
            typedef struct {void *process,*thread; uint32_t pid,tid;} KiteMediaChild;
            typedef struct {
                int64_t processTime,jobTime; uint32_t flags; size_t workingMin,workingMax;
                uint32_t processLimit; uintptr_t affinity; uint32_t priority,scheduling;
            } KiteMediaLimits;
            typedef struct {KiteMediaLimits basic; uint64_t io[6]; size_t memory[4];} KiteMediaJob;
            uint32_t KmError(void) __asm__("GetLastError");
            int KmWide(uint32_t,uint32_t,const char *,int,wchar_t *,int) __asm__("MultiByteToWideChar");
            uint32_t KmEnv(const wchar_t *,wchar_t *,uint32_t) __asm__("GetEnvironmentVariableW");
            uint32_t KmSearch(const wchar_t *,const wchar_t *,const wchar_t *,uint32_t,wchar_t *,wchar_t **) __asm__("SearchPathW");
            void *KmJob(KiteMediaSecurity *,const wchar_t *) __asm__("CreateJobObjectW");
            int KmJobInfo(void *,int,void *,uint32_t) __asm__("SetInformationJobObject");
            int KmPipe(void **,void **,KiteMediaSecurity *,uint32_t) __asm__("CreatePipe");
            int KmAttributes(void *,uint32_t,uint32_t,size_t *) __asm__("InitializeProcThreadAttributeList");
            int KmSet(void *,uint32_t,uintptr_t,void *,size_t,void *,size_t *) __asm__("UpdateProcThreadAttribute");
            void KmClear(void *) __asm__("DeleteProcThreadAttributeList");
            int KmStart(const wchar_t *,wchar_t *,void *,void *,int,uint32_t,void *,const wchar_t *,KiteMediaStartup *,KiteMediaChild *) __asm__("CreateProcessW");
            int KmPeek(void *,void *,uint32_t,uint32_t *,uint32_t *,uint32_t *) __asm__("PeekNamedPipe");
            int KmRead(void *,void *,uint32_t,uint32_t *,void *) __asm__("ReadFile");
            uint32_t KmWait(void *,uint32_t) __asm__("WaitForSingleObject");
            int KmExit(void *,uint32_t *) __asm__("GetExitCodeProcess");
            int KmClose(void *) __asm__("CloseHandle");
        ]]
    end
    local k = ffi.load("kernel32")
    local function check(ok, label)
        if not ok then error(label .. " (Windows " .. tostring(k.KmError()) .. ")", 0) end
    end
    local function wide(text)
        assert(not text:find("\0", 1, true), "Invalid Windows argument.")
        local n = k.KmWide(65001, 8, text, -1, nil, 0)
        assert(n > 0 and n <= 32767, "Invalid UTF-8 or oversized Windows argument.")
        local out = ffi.new("wchar_t[?]", n)
        check(k.KmWide(65001, 8, text, -1, out, n) == n, "UTF-16")
        return out
    end
    local function resolve(exe)
        if exe:find('[/\\]') then
            if not fileExists(exe) and fileExists(exe .. ".exe") then exe = exe .. ".exe" end
            return wide(exe)
        end
        local dirs, dest = ffi.new("wchar_t[32768]"), ffi.new("wchar_t[32768]")
        local n = k.KmEnv(wide("PATH"), dirs, 32768)
        if n == 0 or n >= 32768 then return end
        n = k.KmSearch(dirs, wide(exe), wide(".exe"), 32768, dest, nil)
        if n > 0 and n < 32768 then return dest end
    end
    return function(spec)
        local input, output = ffi.new("void *[2]"), ffi.new("void *[2]")
        local job, child = ffi.new("void *[1]"), ffi.new("KiteMediaChild")
        local attributes
        local function close(pair, i)
            if pair[i] ~= nil then k.KmClose(pair[i]); pair[i] = nil end
        end
        local ok, result, diagnostic, code = pcall(function()
            local program = resolve(spec.executable)
            if not program then return false, "Executable not found: " .. spec.executable, 127 end
            local parts = {quoteProcessArgument(spec.executable)}
            for _, value in ipairs(spec.args or {}) do
                assert(type(value) == "string" or type(value) == "number", "Invalid argument.")
                parts[#parts+1] = quoteProcessArgument(value)
            end
            local line = wide(table.concat(parts, " "))
            local security = ffi.new("KiteMediaSecurity")
            security.size, security.inherit = ffi.sizeof(security), 1
            check(k.KmPipe(input, input+1, security, 0) ~= 0, "Open input")
            close(input, 1)
            check(k.KmPipe(output, output+1, security, 65536) ~= 0, "Open output")
            local handles = ffi.new("void *[2]", input[0], output[1])
            job[0] = k.KmJob(nil, nil)
            check(job[0] ~= nil, "Create job")
            local limits = ffi.new("KiteMediaJob")
            limits.basic.flags = 0x2000
            check(k.KmJobInfo(job[0], 9, limits, ffi.sizeof(limits)) ~= 0, "Set job limits")
            local size = ffi.new("size_t[1]")
            k.KmAttributes(nil, 2, 0, size)
            check(size[0] > 0, "Measure attributes")
            local attrs = ffi.new("uint8_t[?]", size[0])
            check(k.KmAttributes(attrs, 2, 0, size) ~= 0, "Create attributes")
            attributes = attrs
            check(k.KmSet(attrs, 0, 0x20002, handles, ffi.sizeof(handles), nil, nil) ~= 0, "Inherit streams")
            check(k.KmSet(attrs, 0, 0x2000D, job, ffi.sizeof(job), nil, nil) ~= 0, "Attach job")
            local startup = ffi.new("KiteMediaStartup")
            startup.size, startup.attributes, startup.flags = ffi.sizeof(startup), attrs, 0x100
            startup.input, startup.output, startup.errors = input[0], output[1], output[1]
            local dir = spec.executable:gsub("/", "\\"):match("^(.*\\tools\\bin)\\[^\\]+$")
            local cwd = dir and dir:find(";", 1, true) and wide(dir) or nil
            check(k.KmStart(program, line, nil, nil, 1, 0x08080000, nil, cwd, startup, child) ~= 0, "Create process")
            k.KmClose(child.thread)
            close(input, 0)
            close(output, 1)
            local buf, count = ffi.new("char[16384]"), ffi.new("uint32_t[1]")
            local chunks, bytes, finished = {}, 0, false
            while true do
                if not finished and processCancelled() then return false, "Cancelled.", cancelledExitCode end
                local ready = k.KmPeek(output[0], nil, 0, nil, count, nil) ~= 0
                if not ready then check(k.KmError() == 109, "Inspect output") end
                local n = ready and math.min(16384, tonumber(count[0])) or 0
                if n > 0 then
                    check(k.KmRead(output[0], buf, n, count, nil) ~= 0, "Read output")
                    local keep = math.min(processOutputLimit - bytes, tonumber(count[0]))
                    if keep > 0 then
                        chunks[#chunks+1] = ffi.string(buf, keep)
                        bytes = bytes + keep
                    end
                elseif finished then break end
                local wait = k.KmWait(child.process, n > 0 and 0 or 15)
                check(wait == 0 or wait == 258, "Wait for process")
                finished = wait == 0
            end
            check(k.KmExit(child.process, count) ~= 0, "Read exit code")
            return count[0] == 0, table.concat(chunks), tonumber(count[0])
        end)
        if attributes then k.KmClear(attributes) end
        close(job, 0)
        if child.process ~= nil then
            k.KmWait(child.process, 3000)
            k.KmClose(child.process)
        end
        for i=0,1 do close(input,i); close(output,i) end
        if not ok then return false, tostring(result) end
        return result, diagnostic, code
    end
end
local windowsLoaded, runWindows = pcall(windowsRunner)

local function posixRunner()
    if not ffi or (ffi.os ~= "Linux" and ffi.os ~= "OSX") then return nil end
    if not pcall(function() return ffi.C.kite_spawn end) then
        ffi.cdef[[
            int kite_spawn(int *, const char *, const void *, const void *, const char *const *, char **) __asm__("posix_spawn");
            int kite_actions_init(void *) __asm__("posix_spawn_file_actions_init");
            int kite_actions_destroy(void *) __asm__("posix_spawn_file_actions_destroy");
            int kite_actions_open(void *, int, const char *, int, unsigned int) __asm__("posix_spawn_file_actions_addopen");
            int kite_actions_close(void *, int) __asm__("posix_spawn_file_actions_addclose");
            int kite_actions_dup(void *, int, int) __asm__("posix_spawn_file_actions_adddup2");
            int kite_attrs_init(void *) __asm__("posix_spawnattr_init");
            int kite_attrs_destroy(void *) __asm__("posix_spawnattr_destroy");
            int kite_attrs_flags(void *, short) __asm__("posix_spawnattr_setflags");
            int kite_attrs_group(void *, int) __asm__("posix_spawnattr_setpgroup");
            int kite_pipe(int *) __asm__("pipe");
            int kite_fcntl(int, int, ...) __asm__("fcntl");
            int kite_close(int) __asm__("close");
            int kite_wait(int, int *, int) __asm__("waitpid");
            int kite_kill(int, int) __asm__("kill");
            long kite_read(int, void *, size_t) __asm__("read");
            int kite_poll(void *, unsigned long, int) __asm__("poll");
            int kite_access(const char *, int) __asm__("access");
            const char *kite_strerror(int) __asm__("strerror");
            extern char **kite_env __asm__("environ");
            char ***kite_nsenv(void) __asm__("_NSGetEnviron");
        ]]
    end
    local C = ffi.C
    local function message(code) return ffi.string(C.kite_strerror(code)) end
    local function resolve(exe)
        if exe:find("/", 1, true) then return exe end
        local path = (os.getenv("PATH") or "") .. ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/opt/local/bin"
        for dir in path:gmatch("[^:]+") do
            local candidate = joinPath(dir, exe)
            if dir:sub(1, 1) == "/" and C.kite_access(candidate, 1) == 0 and fileExists(candidate) then
                return candidate
            end
        end
    end
    return function(spec)
        if spec.executable:find("\0", 1, true) then return false, "Invalid executable." end
        local exe = resolve(spec.executable)
        if not exe then return false, "Executable not found: " .. spec.executable, 127 end
        local values = {exe}
        for _, value in ipairs(spec.args or {}) do
            if type(value) ~= "string" and type(value) ~= "number" then return false, "Invalid argument." end
            local arg = tostring(value)
            if arg:find("\0", 1, true) then return false, "Invalid argument." end
            values[#values+1] = arg
        end
        local argv = ffi.new("const char *[?]", #values + 1)
        for i, value in ipairs(values) do argv[i-1] = value end
        local env = ffi.os == "OSX" and C.kite_nsenv()[0] or C.kite_env
        local actions, attr = ffi.new("uint64_t[128]"), ffi.new("uint64_t[128]")
        local pid, fds = ffi.new("int[1]"), ffi.new("int[2]")
        local poll = ffi.new("struct {int fd; short events; short revents;}[1]")
        local buf, status = ffi.new("char[16384]"), ffi.new("int[1]")
        if C.kite_pipe(fds) ~= 0 then return false, message(ffi.errno()) end
        for i=0,1 do
            if fds[i] < 3 then
                local fd = C.kite_fcntl(fds[i], 0, ffi.new("int", 3))
                if fd < 0 then
                    local reason = message(ffi.errno())
                    C.kite_close(fds[0]); C.kite_close(fds[1])
                    return false, reason
                end
                C.kite_close(fds[i])
                fds[i] = fd
            end
        end
        local err = C.kite_actions_init(actions)
        local hasActions = err == 0
        if hasActions then err = C.kite_attrs_init(attr) end
        local hasAttrs = err == 0
        if err == 0 then err = C.kite_attrs_flags(attr, 2) end
        if err == 0 then err = C.kite_attrs_group(attr, 0) end
        if err == 0 then err = C.kite_actions_open(actions, 0, "/dev/null", 0, 0) end
        if err == 0 then err = C.kite_actions_close(actions, fds[0]) end
        if err == 0 then err = C.kite_actions_dup(actions, fds[1], 1) end
        if err == 0 then err = C.kite_actions_dup(actions, fds[1], 2) end
        if err == 0 then err = C.kite_actions_close(actions, fds[1]) end
        if err == 0 then err = C.kite_spawn(pid, values[1], actions, attr, argv, env) end
        if hasAttrs then C.kite_attrs_destroy(attr) end
        if hasActions then C.kite_actions_destroy(actions) end
        C.kite_close(fds[1])
        if err ~= 0 then C.kite_close(fds[0]); return false, message(err), 127 end
        local chunks, size, finished, cancelled = {}, 0, false, false
        poll[0].fd, poll[0].events = fds[0], 1
        while true do
            if not finished then
                local rc = C.kite_wait(pid[0], status, 1)
                if rc < 0 and ffi.errno() ~= 4 then
                    local reason = message(ffi.errno())
                    C.kite_close(fds[0])
                    return false, reason
                end
                finished = rc > 0
                if not finished and not cancelled and processCancelled() then
                    cancelled = true
                    C.kite_kill(-pid[0], 9)
                end
            end
            local ready = C.kite_poll(poll, 1, finished and 0 or processPollMs)
            if ready > 0 then
                local n = tonumber(C.kite_read(fds[0], buf, 16384))
                if n > 0 and size < processOutputLimit then
                    local count = math.min(processOutputLimit - size, n)
                    chunks[#chunks+1] = ffi.string(buf, count)
                    size = size + count
                elseif n == 0 or (n < 0 and ffi.errno() ~= 4) then
                    poll[0].fd = -1
                end
            elseif ready < 0 and ffi.errno() ~= 4 then
                local reason = message(ffi.errno())
                if not finished then
                    C.kite_kill(-pid[0], 9)
                    while C.kite_wait(pid[0], status, 0) < 0 and ffi.errno() == 4 do end
                end
                C.kite_close(fds[0])
                return false, reason
            elseif finished and ready == 0 then break end
        end
        C.kite_close(fds[0])
        if cancelled then return false, "Cancelled.", cancelledExitCode end
        local signal = status[0] % 128
        local code = signal == 0 and math.floor(status[0] / 256) % 256 or 128 + signal
        return code == 0, table.concat(chunks), code
    end
end
local posixLoaded, runPosix = pcall(posixRunner)

local function runProcess(commandSpec)
    if type(commandSpec) ~= "table" or type(commandSpec.executable) ~= "string" or trim(commandSpec.executable) == "" or (commandSpec.args ~= nil and type(commandSpec.args) ~= "table") then return false, "The command is invalid." end
    if processCancelled() then return false, "Cancelled.", cancelledExitCode end
    if not PyBridge.isWindows then
        if posixLoaded and runPosix then return runPosix(commandSpec) end
        if not posixLoaded then return false, tostring(runPosix) end
        return PyBridge.run(PyBridge.commandLine(commandSpec.executable, commandSpec.args))
    end
    if not commandSpec.cooperativeCancel then
        if windowsLoaded and runWindows then return runWindows(commandSpec) end
        if not windowsLoaded then return false, tostring(runWindows) end
    end
    local paths, pathError = PyBridge.tempPaths("kite_process", {
        script = ".ps1", stdout = ".stdout.txt", stderr = ".stderr.txt", exit = ".exit.txt", cancel = ".cancel",
    })
    if not paths then return false, pathError or "The temporary directory is unavailable." end
    PyBridge.cleanup(paths)
    local written, writeError = PyBridge.writeFile(paths.script, buildProcessScript(commandSpec, paths))
    if not written then PyBridge.cleanup(paths); return false, writeError or "Could not write the hidden process supervisor." end
    local started, pid = PyBridge.startDetachedScript(paths.script)
    if not started then PyBridge.cleanup(paths); return false, pid or "Could not start the hidden process supervisor." end
    local cancelled = waitForProcess(pid, paths)
    local output = {}
    for _, key in ipairs({"stdout", "stderr"}) do
        local value = PyBridge.readFile(paths[key], processOutputLimit) or ""
        if trim(value) ~= "" then output[#output + 1] = value end
    end
    local exitCode = tonumber(trim(PyBridge.readFile(paths.exit, processExitBytes)))
    local diagnostic = table.concat(output, "\n")
    PyBridge.cleanup(paths)
    if cancelled then return false, diagnostic ~= "" and diagnostic or "Cancelled.", cancelledExitCode end
    if not exitCode then return false, diagnostic ~= "" and diagnostic or "The hidden process ended without reporting an exit code." end
    return exitCode == 0, diagnostic, exitCode
end

PyBridge.quoteProcessArgument = quoteProcessArgument
PyBridge.buildProcessScript = buildProcessScript
PyBridge.runProcess = runProcess

PyBridge.trim = trim
PyBridge.decodedPath = decodedPath
PyBridge.joinPath = joinPath
PyBridge.parentPath = parentPath
PyBridge.fileExists = fileExists
PyBridge.directoryExists = directoryExists
PyBridge.readFile = readFile
PyBridge.fileSize = fileSize
PyBridge.writeFile = writeFile
PyBridge.withAtomicFile = withAtomicFile
PyBridge.replaceFile = replaceFile
PyBridge.removeFile = removeFile
PyBridge.ensureDir = ensureDir
PyBridge.quote = quote
PyBridge.program = program
PyBridge.raw = raw
PyBridge.commandLine = commandLine
PyBridge.run = run
PyBridge.sleep = sleep
PyBridge.chain = chain
PyBridge.uniqueSuffix = uniqueSuffix
PyBridge.tempRoot = tempRoot
PyBridge.tempPaths = tempPaths
PyBridge.cleanup = cleanup
PyBridge.resolvePython = resolvePython
PyBridge.installCommand = installCommand
PyBridge.validModuleName = validModuleName
PyBridge.moduleCommand = moduleCommand
PyBridge.runModule = runModule
PyBridge.scriptCommand = scriptCommand
PyBridge.runScript = runScript
PyBridge.runDetachedScript = runDetachedScript
PyBridge.startDetachedScript = startDetachedScript
PyBridge.processExists = processExists

return PyBridge
end)()

local Media = (function(PyBridge)
local moduleVersion = "1.4.0"
local Media = { VERSION = moduleVersion, version = moduleVersion }

local LineOps = Core.LineOps
local pngSignature = "\137PNG\r\n\26\n"
local pngMinimumSize = 33
local pngHeaderSize = 13
local pngIntegerSize = 4
local pngChunkOverhead = 12
local minimumRateSamples = 16
local defaultTimecodeToleranceMs = 1.1
local commonRateTolerance = 0.02

local trim = Core.trim
local finiteNumber = Core.finiteNumber

local fileExists = PyBridge.fileExists
local decodedPath = PyBridge.decodedPath
local projectProperties = LineOps.projectProperties

local function isDummy(path)
    local value = trim(path):lower()
    return value == "" or value:match("^%?dummy") ~= nil or value:match("^dummy:") ~= nil
end

local function projectPath(kind, options)
    options = type(options) == "table" and options or {}
    kind = kind == "audio" and "audio" or "video"
    local properties = projectProperties()
    local candidates = {}
    local function append(value)
        value = trim(value)
        if value ~= "" and not isDummy(value) then
            for _, existing in ipairs(candidates) do if existing == value then return end end
            candidates[#candidates + 1] = value
        end
    end
    append(properties[kind .. "_file"])
    append(decodedPath("?" .. kind))
    if kind == "audio" and options.fallbackVideo ~= false then
        append(properties.video_file)
        append(decodedPath("?video"))
    end
    if options.requireExisting == false then return candidates[1], candidates end
    for _, path in ipairs(candidates) do if fileExists(path) then return path, candidates end end
    return nil, candidates
end

local function frameFromMs(milliseconds)
    if not aegisub or type(aegisub.frame_from_ms) ~= "function" then return nil end
    milliseconds = finiteNumber(milliseconds)
    if not milliseconds then return nil end
    local ok, value = pcall(aegisub.frame_from_ms, milliseconds)
    value = ok and finiteNumber(value) or nil
    if value then return value end
    return nil
end

local function msFromFrame(frame)
    if not aegisub or type(aegisub.ms_from_frame) ~= "function" then return nil end
    frame = finiteNumber(frame)
    if not frame then return nil end
    local ok, value = pcall(aegisub.ms_from_frame, frame)
    value = ok and finiteNumber(value) or nil
    if value then return value end
    return nil
end

local function exclusiveEndFrame(startTime, endTime)
    startTime, endTime = finiteNumber(startTime), finiteNumber(endTime)
    if not startTime or not endTime or endTime <= startTime then return nil end
    local first, last = frameFromMs(startTime), frameFromMs(endTime)
    if first and last and last > first then return last end
end

local function selectionWindow(subtitles, selection, options)
    options = type(options) == "table" and options or {}
    local predicate = function(line)
        if not line or line.class ~= "dialogue" then return false end
        if options.includeComments ~= true and line.comment then return false end
        local startTime, endTime = finiteNumber(line.start_time), finiteNumber(line.end_time)
        if not startTime or not endTime then return false end
        if options.positiveDuration ~= false and endTime <= startTime then return false end
        return true
    end
    local records, rejected = LineOps.selectedLines(subtitles, selection, predicate, options.requireAll == true)
    if not records then return nil, "selection contains unsupported lines", rejected end
    if #records == 0 then return nil, "select at least one valid dialogue line", rejected end
    local indices, minimumStart, maximumEnd = {}, nil, nil
    for _, record in ipairs(records) do
        local line = record.line
        local startTime, endTime = finiteNumber(line.start_time), finiteNumber(line.end_time)
        indices[#indices + 1] = record.index
        minimumStart = math.min(minimumStart or startTime, startTime)
        maximumEnd = math.max(maximumEnd or endTime, endTime)
    end
    table.sort(indices)
    local startFrame = frameFromMs(minimumStart)
    local endFrame = exclusiveEndFrame(minimumStart, maximumEnd)
    if options.requireFrames ~= false and (not startFrame or not endFrame or endFrame <= startFrame) then
        return nil, "the selection covers no loaded video frames", rejected
    end
    return {
        records = records,
        rejected = rejected,
        indices = indices,
        min_start = minimumStart,
        max_end = maximumEnd,
        start_frame = startFrame,
        end_frame = endFrame,
        frame_count = startFrame and endFrame and (endFrame - startFrame) or nil,
    }
end

local commonRates = {
    { value = 24000 / 1001, text = "24000/1001" },
    { value = 24, text = "24" },
    { value = 25, text = "25" },
    { value = 30000 / 1001, text = "30000/1001" },
    { value = 30, text = "30" },
    { value = 50, text = "50" },
    { value = 60000 / 1001, text = "60000/1001" },
    { value = 60, text = "60" },
}

local function frameRate(startFrame, endFrame)
    startFrame = finiteNumber(startFrame)
    endFrame = finiteNumber(endFrame)
    if not startFrame or not endFrame or endFrame <= startFrame then return nil end
    local startTime = msFromFrame(startFrame)
    local endTime = msFromFrame(endFrame)
    if not startTime or not endTime or endTime <= startTime then return nil end
    return (endFrame - startFrame) * 1000 / (endTime - startTime)
end

local function constantFrameRate(startFrame, endFrame, options)
    options = type(options) == "table" and options or {}
    startFrame = finiteNumber(startFrame)
    endFrame = finiteNumber(endFrame)
    if not startFrame or not endFrame or endFrame <= startFrame then return false, nil, { reason = "invalid range" } end
    local startTime = msFromFrame(startFrame)
    local endTime = msFromFrame(endFrame)
    if not startTime or not endTime or endTime <= startTime then return false, nil, { reason = "timecodes unavailable" } end
    local count = endFrame - startFrame
    local requestedSamples = finiteNumber(options.maximumSamples)
    local maximumSamples = requestedSamples and math.max(minimumRateSamples, math.floor(requestedSamples))
        or math.max(1, math.ceil(count))
    local step = math.max(1, math.ceil(count / maximumSamples))
    local minimumDuration, maximumDuration, maximumPhase = nil, nil, 0
    local sampled = 0
    local function inspect(frame, current, following)
        if frame < startFrame or frame >= endFrame then return true end
        current = current or msFromFrame(frame)
        following = following or msFromFrame(frame + 1)
        if not current or not following or following <= current then return false end
        local duration = following - current
        minimumDuration = math.min(minimumDuration or duration, duration)
        maximumDuration = math.max(maximumDuration or duration, duration)
        local expected = startTime + (endTime - startTime) * (frame - startFrame) / count
        maximumPhase = math.max(maximumPhase, math.abs(current - expected))
        sampled = sampled + 1
        return true
    end
    if step == 1 then
        local current = startTime
        for frame = startFrame, endFrame - 1 do
            local following = frame + 1 == endFrame and endTime or msFromFrame(frame + 1)
            if not inspect(frame, current, following) then
                return false, nil, { reason = "invalid timecode", frame = frame }
            end
            current = following
        end
    else
        local frame = startFrame
        while frame < endFrame do
            if not inspect(frame) then return false, nil, { reason = "invalid timecode", frame = frame } end
            frame = frame + step
        end
        if endFrame - 1 >= startFrame and ((endFrame - 1 - startFrame) % step ~= 0) then
            if not inspect(endFrame - 1) then return false, nil, { reason = "invalid timecode", frame = endFrame - 1 } end
        end
    end
    local durationTolerance = math.max(0, finiteNumber(options.durationTolerance) or defaultTimecodeToleranceMs)
    local phaseTolerance = math.max(0, finiteNumber(options.phaseTolerance) or defaultTimecodeToleranceMs)
    local rate = count * 1000 / (endTime - startTime)
    local constant = minimumDuration ~= nil
        and maximumDuration - minimumDuration <= durationTolerance
        and maximumPhase <= phaseTolerance
    return constant, rate, {
        sampled = sampled,
        minimum_duration = minimumDuration,
        maximum_duration = maximumDuration,
        maximum_phase = maximumPhase,
        start_time = startTime,
        end_time = endTime,
    }
end

local function frameRateArgument(startFrame, endFrame, options)
    options = type(options) == "table" and options or {}
    local rate
    if options.requireConstant == false then
        rate = frameRate(startFrame, endFrame)
    else
        local constant
        constant, rate = constantFrameRate(startFrame, endFrame, options)
        if not constant then return nil, rate end
    end
    if not rate then return nil end
    for _, candidate in ipairs(commonRates) do
        if math.abs(rate - candidate.value) <= commonRateTolerance then return candidate.text, rate end
    end
    return string.format("%.6f", rate):gsub("0+$", ""):gsub("%.$", ""), rate
end

local fileSize = PyBridge.fileSize

local function verifyPng(path)
    local handle = io.open(path, "rb")
    if not handle then return false, "missing" end
    local signature = handle:read(#pngSignature)
    if signature ~= pngSignature then handle:close(); return false, "invalid" end
    local size = handle:seek("end")
    if not size or size < pngMinimumSize then handle:close(); return false, "empty" end
    handle:seek("set", #pngSignature)
    local function uint32(bytes)
        if type(bytes) ~= "string" or #bytes ~= pngIntegerSize then return nil end
        local a, b, c, d = bytes:byte(1, pngIntegerSize)
        return ((a * 256 + b) * 256 + c) * 256 + d
    end
    local seenHeader, seenData, seenEnd = false, false, false
    while true do
        local cursor = handle:seek()
        if not cursor or cursor + pngChunkOverhead > size then break end
        local length = uint32(handle:read(pngIntegerSize))
        local kind = handle:read(pngIntegerSize)
        local position = handle:seek()
        if not length or not kind or #kind ~= pngIntegerSize or not position
            or length > size - position - pngIntegerSize then break end
        if not seenHeader and kind ~= "IHDR" then break end
        if kind == "IHDR" then
            if seenHeader or length ~= pngHeaderSize then break end
            local header = handle:read(length)
            local width = header and uint32(header:sub(1, 4)) or nil
            local height = header and uint32(header:sub(5, 8)) or nil
            if not width or not height or width <= 0 or height <= 0 then break end
            seenHeader = true
        else
            if kind == "IDAT" and length > 0 then seenData = true end
            if not handle:seek("cur", length) then break end
        end
        local checksum = handle:read(pngIntegerSize)
        if not checksum or #checksum ~= pngIntegerSize then break end
        if kind == "IEND" then
            seenEnd = length == 0
            break
        end
    end
    handle:close()
    if not (seenHeader and seenData and seenEnd) then return false, "invalid" end
    return true, size
end

local function filterPath(path)
    local value = tostring(path or "")
    value = value:gsub("\\", "\\\\")
    value = value:gsub(":", "\\:")
    value = value:gsub("'", "\\'")
    value = value:gsub(",", "\\,")
    value = value:gsub(";", "\\;")
    value = value:gsub("%[", "\\[")
    value = value:gsub("%]", "\\]")
    return value
end

Media.trim = trim
Media.fileExists = fileExists
Media.decodedPath = decodedPath
Media.projectProperties = projectProperties
Media.isDummy = isDummy
Media.projectPath = projectPath
Media.frameFromMs = frameFromMs
Media.msFromFrame = msFromFrame
Media.exclusiveEndFrame = exclusiveEndFrame
Media.selectionWindow = selectionWindow
Media.frameRate = frameRate
Media.constantFrameRate = constantFrameRate
Media.frameRateArgument = frameRateArgument
Media.fileSize = fileSize
Media.verifyPng = verifyPng
function Media.imageSequencePattern(path)
    local prefix, suffix = path:match("^(.*)(%%0[1-9]%d*d%.png)$")
    assert(prefix, "Expected a numbered PNG pattern.")
    return prefix:gsub("%%", "%%%%") .. suffix
end
Media.filterPath = filterPath
function Media.filterFileName(path)
    local value = tostring(path or "")
    if PyBridge.isWindows then value = value:gsub("\\", "/") end
    return filterPath(filterPath(value))
end

return Media
end)(PyBridge)

PyBridge.Media = Media

if depctrl then
    PyBridge.version = depctrl
    return depctrl:register(PyBridge)
end
return PyBridge
