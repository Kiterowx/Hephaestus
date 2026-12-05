param(
    [ValidatePattern('^[0-9a-fA-F]{64}$')]
    [string]$ReleasePublicKey = $env:HEPHAESTUS_RELEASE_PUBLIC_KEY,
    [string]$TargetDirectory = $env:CARGO_TARGET_DIR
)
$ErrorActionPreference = 'Stop'
if (!$ReleasePublicKey) { throw 'Set HEPHAESTUS_RELEASE_PUBLIC_KEY to the Ed25519 public key as 64 hexadecimal digits.' }
$env:HEPHAESTUS_RELEASE_PUBLIC_KEY = $ReleasePublicKey
$workspace = [IO.Path]::GetFullPath($PSScriptRoot)
$cargoRoot = if ($env:CARGO_HOME) { [IO.Path]::GetFullPath($env:CARGO_HOME) } else { Join-Path $env:USERPROFILE '.cargo' }
$buildTarget = if ($TargetDirectory) { [IO.Path]::GetFullPath($TargetDirectory) } else { Join-Path $workspace 'target' }
$env:CARGO_TARGET_DIR = $buildTarget
$prefixes = [ordered]@{}
$prefixes[[IO.Path]::GetFullPath($env:USERPROFILE)] = '/user'
$prefixes[$cargoRoot] = '/cargo'
$prefixes[$workspace] = '/src'
$prefixes[$buildTarget] = '/target'
$flags = @('-Ccontrol-flow-guard=yes', '-Clink-arg=/CETCOMPAT', '-Clink-arg=/Brepro')
foreach ($prefix in ($prefixes.Keys | Sort-Object Length)) {
    $flags += "--remap-path-prefix=$prefix=$($prefixes[$prefix])"
}
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
Push-Location $workspace
try {
    $toolchain = rustc -vV
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $targetOptions = @()
    if ($toolchain -notcontains 'host: x86_64-pc-windows-msvc') {
        $targetOptions = @('--target', 'x86_64-pc-windows-msvc')
    }
    cargo build --locked --release @targetOptions --package hephaestus --package hephaestus-package
    exit $LASTEXITCODE
} finally {
    Pop-Location
}
