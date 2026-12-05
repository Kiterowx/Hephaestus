$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($env:HEPHAESTUS_MIGRATION_HOME)
$comparison = [StringComparison]::OrdinalIgnoreCase
$pythonHash = 'e74272a824e23702dfb5f3e11c3660ceabac7487e3366d4551391db5cd762853'
$hash = [Security.Cryptography.SHA256]::Create()

function Safe-Path([string]$base, [string]$relative) {
    if ([IO.Path]::IsPathRooted($relative) -or $relative.Contains(':')) { return }
    $path = [IO.Path]::GetFullPath([IO.Path]::Combine($base,$relative))
    if (!$path.StartsWith($root + '\',$comparison)) { return }
    $current = $path
    while ($current.Length -ge $root.Length) {
        if (([IO.File]::Exists($current) -or [IO.Directory]::Exists($current)) -and
            ([IO.File]::GetAttributes($current) -band [IO.FileAttributes]::ReparsePoint)) { return }
        if ([IO.Directory]::Exists($current) -and (Test-Path -LiteralPath ([IO.Path]::Combine($current,'.git')))) { return }
        if ($current.Equals($root,$comparison)) { return $path }
        $current = [IO.Path]::GetDirectoryName($current)
    }
}

function File-Hash([string]$path) {
    $file = [IO.File]::OpenRead($path)
    try { return [Convert]::ToBase64String($hash.ComputeHash($file)) } finally { $file.Dispose() }
}

function Prune-Empty([string]$dir) {
    if (!(Safe-Path $root $dir.Substring($root.Length + 1)) -or ![IO.Directory]::Exists($dir)) { return }
    foreach ($child in [IO.Directory]::EnumerateDirectories($dir)) {
        if (!([IO.File]::GetAttributes($child) -band [IO.FileAttributes]::ReparsePoint)) { Prune-Empty $child }
    }
    if (![IO.Directory]::EnumerateFileSystemEntries($dir).GetEnumerator().MoveNext()) { [IO.Directory]::Delete($dir) }
}

function Remove-VenvFiles([string]$dir) {
    $config = Safe-Path $dir 'pyvenv.cfg'
    if (!$config -or ![IO.File]::Exists($config)) { return }
    $lines = [IO.File]::ReadAllLines($config)
    if ($lines.Count -ne 5 -or $lines[0] -notmatch '^home = ([A-Za-z]:\\.+)$') { return }
    $pythonHome = $Matches[1]
    if ($lines[1] -ne 'include-system-site-packages = false' -or $lines[2] -notmatch '^version = 3\.\d+\.\d+$' -or
        $lines[3] -ne ('executable = ' + [IO.Path]::Combine($pythonHome,'python.exe'))) { return }
    $command = [IO.Path]::Combine($pythonHome,'python.exe') + ' -m venv '
    if ($lines[4] -notin (('command = ' + $command + $dir),('command = ' + $command + '--without-scm-ignore-files ' + $dir))) { return }
    $scripts = [IO.Path]::Combine($pythonHome,'Lib','venv','scripts')
    $name = [IO.Path]::GetFileName($dir)
    $vars = @{__VENV_DIR__=$dir; __VENV_NAME__=$name; __VENV_PROMPT__=$name; __VENV_BIN_NAME__='Scripts'; __VENV_PYTHON__=[IO.Path]::Combine($dir,'Scripts','python.exe')}
    foreach ($file in 'activate','activate.fish','activate.bat','deactivate.bat','Activate.ps1','python.exe','pythonw.exe') {
        $path = Safe-Path $dir ('Scripts/' + $file)
        if (!$path -or ![IO.File]::Exists($path)) { continue }
        if ($file.EndsWith('.exe')) {
            $launcher = if ($file -eq 'pythonw.exe') { 'venvwlauncher.exe' } else { 'venvlauncher.exe' }
            foreach ($source in $launcher,$file) {
                $template = [IO.Path]::Combine($scripts,'nt',$source)
                if ([IO.File]::Exists($template) -and (File-Hash $template) -ceq (File-Hash $path)) { [IO.File]::Delete($path); break }
            }
            continue
        }
        foreach ($kind in 'nt','common') {
            $template = [IO.Path]::Combine($scripts,$kind,$file)
            if (![IO.File]::Exists($template)) { continue }
            $expected = [IO.File]::ReadAllText($template)
            foreach ($key in $vars.Keys) {
                $value = $vars[$key]
                if ($file.EndsWith('.ps1')) { $value = "'" + $value.Replace("'","''") + "'" }
                elseif ($file -in 'activate','activate.fish' -and $value -cnotmatch '^[a-zA-Z0-9_@%+=:,./-]+$') {
                    $quote = "'" + [char]34 + "'" + [char]34 + "'"
                    $value = "'" + $value.Replace("'",$quote) + "'"
                }
                $expected = $expected.Replace($key,$value)
            }
            if ([string]::Equals([IO.File]::ReadAllText($path),$expected,[StringComparison]::Ordinal)) { [IO.File]::Delete($path) }
            break
        }
    }
    [IO.File]::Delete($config)
}

function Remove-Runtime([string]$relative) {
    $envDir = Safe-Path $root $relative
    if (!$envDir -or ![IO.Directory]::Exists($envDir)) { return }
    $site = Safe-Path $envDir 'Lib/site-packages'
    if (!$site -or ![IO.Directory]::Exists($site)) { return }
    $packages = @{}
    foreach ($dir in [IO.Directory]::EnumerateDirectories($site,'*.dist-info')) {
        $meta = Safe-Path $dir 'METADATA'
        $record = Safe-Path $dir 'RECORD'
        if (!$meta -or !$record -or ![IO.File]::Exists($meta) -or ![IO.File]::Exists($record)) { continue }
        $name = $null
        $deps = @()
        foreach ($line in [IO.File]::ReadLines($meta)) {
            if ($line -eq '') { break }
            if ($line -match '^Name:\s*([a-zA-Z0-9._-]+)') { $name = $Matches[1] -replace '[-_.]+','-' }
            if ($line -notmatch ';\s*.*\bextra\b' -and $line -match '^Requires-Dist:\s*([a-zA-Z0-9._-]+)') { $deps += $Matches[1] -replace '[-_.]+','-' }
        }
        if ($name) { $packages[$name] = @{record=$record; deps=$deps; requested=[IO.File]::Exists([IO.Path]::Combine($dir,'REQUESTED'))} }
    }
    $roots = @('fansub-automatons','pip','setuptools','wheel','torch','onnxruntime','onnxruntime-gpu')
    $pending = [Collections.Generic.Stack[string]]::new()
    foreach ($name in $roots) { $pending.Push($name) }
    $seen = @{}
    while ($pending.Count) {
        $name = $pending.Pop()
        if ($seen.ContainsKey($name) -or !$packages.ContainsKey($name)) { continue }
        $seen[$name] = $true
        foreach ($dep in $packages[$name].deps) { $pending.Push($dep) }
    }
    foreach ($name in $packages.Keys) {
        if (!$seen.ContainsKey($name) -or ($packages[$name].requested -and $name -notin $roots)) { return }
    }
    $manifests = @()
    foreach ($name in $seen.Keys) {
        $record = $packages[$name].record
        $rows = @(Import-Csv -LiteralPath $record -Header name,digest,size -Encoding UTF8)
        foreach ($row in $rows) {
            $path = Safe-Path $site $row.name
            if (!$path -or !$path.StartsWith($envDir+'\',$comparison) -or ![IO.File]::Exists($path)) { continue }
            if ($row.digest -cmatch '^sha256=([A-Za-z0-9_-]{43})$') {
                $expected = $Matches[1].Replace('-','+').Replace('_','/') + '='
                if (([IO.FileInfo]$path).Length -eq [long]$row.size -and (File-Hash $path) -ceq $expected) {
                    if ($path -eq ([IO.Path]::Combine([IO.Path]::GetDirectoryName($record),'METADATA'))) { $manifests += $path }
                    else { [IO.File]::Delete($path) }
                }
            } elseif (!$row.digest -and $path -match '\\__pycache__\\[^\\]+\.cpython-\d+(\.opt-\d+)?\.pyc$') {
                [IO.File]::Delete($path)
            }
        }
        $manifests += $record
    }
    $claims = [Collections.Generic.List[IO.FileStream]]::new()
    try {
        foreach ($manifest in $manifests) {
            $claims.Add([IO.FileStream]::new($manifest,[IO.FileMode]::Open,[Security.AccessControl.FileSystemRights]::Delete,
                ([IO.FileShare]::Read -bor [IO.FileShare]::Delete),4096,[IO.FileOptions]::None))
        }
        foreach ($manifest in $manifests) { [IO.File]::Delete($manifest) }
    } finally {
        foreach ($claim in $claims) { $claim.Dispose() }
    }
    Remove-VenvFiles $envDir
    $ignore = Safe-Path $envDir '.gitignore'
    if ($ignore -and [IO.File]::Exists($ignore) -and [IO.File]::ReadAllText($ignore).Trim() -cmatch '^# Created by venv; see https://docs\.python\.org/3/library/venv\.html\.\r?\n\*$') { [IO.File]::Delete($ignore) }
    Prune-Empty $envDir
}

$managed = ConvertFrom-Json -InputObject $env:HEPHAESTUS_MIGRATION_RUNTIMES
foreach ($id in $managed) { Remove-Runtime $id }
$runtimes = Safe-Path $root 'runtimes'
if ($runtimes -and [IO.Directory]::Exists($runtimes)) {
    foreach ($dir in [IO.Directory]::EnumerateDirectories($runtimes)) {
        if ([IO.File]::Exists([IO.Path]::Combine($dir,'pyvenv.cfg'))) { return }
    }
    if (![IO.Directory]::EnumerateFileSystemEntries($runtimes).GetEnumerator().MoveNext()) { [IO.Directory]::Delete($runtimes) }
}
if ([IO.File]::Exists([IO.Path]::Combine($root,'runtime','pyvenv.cfg'))) { return }
$base = Safe-Path $root 'python-3.13.7'
$archive = Safe-Path $root 'downloads/e74272a824e2-python-3.13.7.zip'
$archives = @()
foreach ($candidate in $archive,(Safe-Path $root 'release/assets/python-3.13.7.zip')) {
    if ($candidate -and [IO.File]::Exists($candidate)) {
        $digest = [BitConverter]::ToString([Convert]::FromBase64String((File-Hash $candidate))).Replace('-','')
        if ($digest -eq $pythonHash) { $archives += $candidate }
    }
}
if ($base -and [IO.Directory]::Exists($base)) {
    $marker = Safe-Path $base 'verified.sha256'
    if (!$marker -or ![IO.File]::Exists($marker) -or [IO.File]::ReadAllText($marker).Trim() -ne $pythonHash -or !$archives.Count) { return }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [IO.Compression.ZipFile]::OpenRead($archives[0])
    try {
        foreach ($entry in $zip.Entries) {
            $path = Safe-Path $base $entry.FullName
            if (!$path -or !$path.StartsWith($base+'\',$comparison) -or ![IO.File]::Exists($path) -or ([IO.FileInfo]$path).Length -ne $entry.Length) { continue }
            $stream = $entry.Open()
            try { $digest = [Convert]::ToBase64String($hash.ComputeHash($stream)) } finally { $stream.Dispose() }
            if ((File-Hash $path) -ceq $digest) { [IO.File]::Delete($path) }
        }
    } finally { $zip.Dispose() }
    $lock = Safe-Path $base 'bootstrap.lock'
    if ($lock -and [IO.File]::Exists($lock) -and ([IO.FileInfo]$lock).Length -eq 0) { [IO.File]::Delete($lock) }
    [IO.File]::Delete($marker)
    Prune-Empty $base
}
if ($archive -and $archives -contains $archive) { [IO.File]::Delete($archive) }
