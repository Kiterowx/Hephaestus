# Building Hephaestus

Use one release key and the same version for Windows x64, Linux x64 and macOS arm64. Each platform has a separate [resource inventory](../assets/offline). Building requires Rust with edition 2024 and stable file locking, Cargo, Git and a C/C++ toolchain. Keep `Cargo.lock` and the GPUI revision together. To build without network access, populate the Cargo cache beforehand and use `--frozen`. Installation and updates always read local files.

| Build host | Native dependencies |
| --- | --- |
| Windows x64 | Visual Studio C++ build tools, the Windows SDK and the Rust MSVC toolchain |
| Linux x64 | GCC or Clang, pkg-config, Clang with libclang, Fontconfig, XCB, XKB and Wayland development libraries. Build on the oldest supported system or link against a matching sysroot. |
| macOS arm64 | Xcode with the macOS SDK, Clang, Rust for Apple Silicon and Python 3.11+ to prepare the application bundle. GPUI builds Metal shaders at runtime. |

## Keys and binaries

Keep the Ed25519 private key outside the repository, resources and release archives. Back it up securely. Reuse the current signing key for updates. To start a new release channel, run the following commands once from the repository root in a POSIX shell. The examples use Cargo's default target directory.

```sh
cargo build --locked --release -p hephaestus-package --bin hephaestus-pack
pack="$PWD/target/release/hephaestus-pack"
key="$HOME/.config/hephaestus-signing/release.pk8"
mkdir -p "$(dirname "$key")"
"$pack" --keygen "$key" > "$key.pub.new" && mv "$key.pub.new" "$key.pub"
```

Set `key` to the existing private key path for later builds. Distribute the public key to all build machines. Rebuild the program, launcher and packer whenever the public key changes.

```sh
export HEPHAESTUS_RELEASE_PUBLIC_KEY="$(cat "$key.pub")"
cargo build --locked --release --workspace
bin="$PWD/target/release"
pack="$bin/hephaestus-pack"
```

In a Windows developer PowerShell, set `$publicKeyFile` to the public key path and run the build script. Use the matching target subdirectory if you specify a target triple.

```powershell
$env:HEPHAESTUS_RELEASE_PUBLIC_KEY = (Get-Content -Raw $publicKeyFile).Trim()
.\build-native.ps1
$bin = Join-Path $PWD "target\release"
$pack = Join-Path $bin "hephaestus-pack.exe"
```

The packer can assemble releases from different build hosts. Keep the unpackaged `hephaestus` and `hephaestus-launch` executables together. On Windows they have the `.exe` extension. On Unix include `libhephaestus_bridge.so` or `libhephaestus_bridge.dylib` in the same directory. On macOS prepare the icon and property list there before packing. The output directory must be new.

```sh
python3 maintenance/macos_app.py --launcher "$bin" "$bin/Hephaestus.app"
```

## Local resources

Use the `Hephaestus/releases/portable` directory of a complete package for the target platform as `stage`. Verify the source with its trusted public key before using it. For example, set `original` to the path of `bin/hephaestus` inside that release, or to a self-contained installer. Keep its `.resources` file beside the program when present. Use `bin/hephaestus.exe` on Windows.

```sh
"$pack" --verify "$original" "$originalKey"
```

To obtain a separate resource tree from either format, set `stage` to a new directory and run the following command.

```sh
"$pack" --extract "$original" "$originalKey" "$stage"
```

The packer checks each third-party file against its SHA-256 inventory. It reads the current Automation sources from `integrations/aegisub` and the native files from the build directory. To change a dependency, review its [source](../assets/offline-sources.txt), license, supported architectures and ABI before updating the inventory. Keep filenames and case intact. Use `maintenance/compile_automation.lua` with LuaJIT and MoonScript 0.8.0 on a staging copy of the selected MoonScript sources. The script writes Lua files beside them.

The default package contains the Fast model. Quality and CUDA can be imported after installation. To include Quality in a private build, place the verified checkpoint at `$stage/providers/separator/models/quality/bs-roformer.ckpt` and append `--quality` to the packaging command. Check redistribution rights before including model weights. The ONNX graph in the source tree has no trained weights. Regenerate it only when changing the model implementation, using `python3 maintenance/quality_graph.py bs-roformer.ckpt rebuilt.onnx` with ONNX 1.20.1.

## Portable package

Choose a new output folder for each target. Run from the repository root. The two top-level folders, `automation` and `Hephaestus`, also form the offline installer.

```sh
out="$PWD/dist/portable"
"$pack" --portable "$bin/hephaestus" "$stage" "$key" "$out"
"$pack" --verify "$out/Hephaestus/releases/portable/bin/hephaestus" "$HEPHAESTUS_RELEASE_PUBLIC_KEY"
```

On Windows set `$stage` and `$privateKeyFile` to the local resource directory and private key path.

```powershell
$out = Join-Path $PWD "dist\portable"
& $pack --portable "$bin\hephaestus.exe" $stage $privateKeyFile $out
if ($LASTEXITCODE) { throw "Packaging failed" }
& $pack --verify "$out\Hephaestus\releases\portable\bin\hephaestus.exe" $env:HEPHAESTUS_RELEASE_PUBLIC_KEY
if ($LASTEXITCODE) { throw "Verification failed" }
```

Verification checks the signature, executable and length and BLAKE3 digest of every declared asset. Check the complete distribution archive separately, including its top-level launcher, configuration and autoload macro. Preserve Unix execute bits. Extract a fresh copy, run `doctor --device cpu` using the launcher and check the Automation menu in the target editor. Repeat with an existing installation before publishing an update.

## Self-contained installer

Use `--bundle` in place of `--portable` to build a separate installer. Verify the resulting `$out/hephaestus` or `$out/hephaestus.exe` directly. On macOS the resources remain beside the executable. To create an application bundle from this format, use the following commands.

```sh
python3 maintenance/macos_app.py "$out" dist/Hephaestus.app \
  --packer "$pack" --public-key "$HEPHAESTUS_RELEASE_PUBLIC_KEY"
ditto -c -k --keepParent dist/Hephaestus.app dist/Hephaestus-macOS-arm64.zip
```

The internal manifest signature is independent of Authenticode and Apple Developer ID. Sign binaries before sealing their hashes. For public macOS builds, account for the application signature and notarization in the release process. Check the final archive on a clean destination with the platform's security controls enabled. Verify the manifest again after any signing step.
