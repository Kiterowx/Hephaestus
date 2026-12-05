# Hephaestus 2.2.0

![Hephaestus](assets/hephaestus.svg)

Hephaestus adds seven tools for typesetting, timing and muxing to Aegisub on Windows.

| Tool    | What it does                                                                       |
| ------- | ---------------------------------------------------------------------------------- |
| Drawing | Convert images, SVG files and image sequences into ASS drawings.                   |
| Mask    | Select a surface, mask a sign and reconstruct the background behind it.            |
| Motion  | Track a region of the video and apply its motion to selected subtitle lines.       |
| Warp    | Adjust a sign's perspective or mesh across layers and restore its original events. |
| Audio   | Time dialogue, analyze speech, isolate vocals and export waveforms or keyframes.   |
| Blur    | Sample the video to match a sign's blur to its surroundings.                       |
| Muxing  | Combine video, audio, subtitles, chapters, fonts and other attachments in an MKV.  |

## Install

1. On Windows 10 or 11 x64, download `hephaestus.exe` from the [Windows release](https://github.com/Kiterowx/Hephaestus/releases/latest) and close Aegisub.
2. Run the installer and choose **Install all**, or select individual tools. For Audio, select **Fast** or **Quality** to include vocal separation. **Install all** includes both profiles.
3. Choose **Open Aegisub**. The tools appear under **Automation → Hephaestus → Automata**.

The installer shows the estimated download, the space needed to install the selected components and the free space on the destination drive.

The installer uses the copies of `curl.exe` and `tar.exe` supplied with Windows. Automatic detection uses a compatible 64-bit Aegisub build with LuaJIT and video frame access. For a portable Aegisub, select the folder containing `aegisub.exe` and `config.json`, then choose **Use existing copy**. **Download Aegisub** switches to the standard profile. To open a portable copy from the command line, use `hephaestus.exe open-aegisub --aegisub <profile-folder>`. If the bundled editor reports a startup error in a deeply nested folder, choose a shorter installation path.

Run the installer from the Windows account that uses Aegisub. Choose local folders without symbolic links or junctions. The default installation folder is `%LOCALAPPDATA%\Kiterow\Hephaestus`. The installer places the macro in `automation/autoload` and its Lua modules in `automation/include` under the selected Aegisub profile. The macro reads the installation location from `config/kite.Automatons.json`, launches the active executable and exchanges requests over a local Windows named pipe. Editors that need Aegisub video frames use shared memory.

To update, run the new executable, select the same Aegisub profile and installation folder, and choose **Update installed**. With all tools and both vocal profiles installed, choose **Update all**. The installer checks files by content and downloads missing or changed components. To resume a cancelled or interrupted download, run the same executable again and select the same installation folder. If the server does not accept a partial download, the installer restarts that file.

Shortcuts and favorites stay in your Aegisub profile. If a shortcut points to a renamed command, reassign it in Aegisub's hotkey settings.

Choose **Automation → Hephaestus → Manage** to open the same window from Aegisub. **Install** adds or updates tools. **Check** runs diagnostics on the installed version and checks the automation files. For command-line diagnostics, run `doctor --home <installation-folder>` with the active executable under `releases/<release>/bin`, where `<release>` is the value in `native.json`. **Settings** selects the compute device, vocal models and the vocal separation runtime.

To switch from Fansub Automatons, select the existing installation folder and profile, even if the installed version is 2.5.1. After activation, the installer removes recognized files from previous installations. It preserves modified files and projects. If an older installation is in use, close it and run the installer again. Rescan the autoload directory in Aegisub after updating.

Warp opens current saved meshes. For older mesh projects, restore the source events in the original editor before upgrading.

This PowerShell command installs Drawing on its own.

```powershell
.\hephaestus.exe install --modules drawing 2>&1 | Out-Host
```

Use `install --modules timing` for speech detection, waveforms and keyframes. Add `--vocals fast`, `--vocals quality` or `--vocals fast,quality` to install vocal separation. Use `--home` to choose the installation folder and `--aegisub` to specify a portable Aegisub profile.

## Use

Select the subtitle lines you want to edit. Open the video for frame-based tools, then apply your changes in the tool window. **Edit → Undo** restores the previous subtitle events.

In Mask, choose **Magnetic lasso** and click along an edge to place anchors. Press Enter to finish the selection. Choose **Correct edge** to redraw part of an existing boundary. In Warp, select **Texture** and Alt-click a glyph to edit it individually. Drag a numeric slider to adjust its value or click its number to enter an exact value.

In Mask, **Surface detection** enables ink removal and background reconstruction. Use **Find inside clip** to restrict detection to the current line's clip, or **Use whole clip** to restore its full area.

In Warp, **Texture** scales the content around a movable pivot without moving the mesh. Unlock **Aspect** to scale each axis separately. **Deform clips** links the clips to the surface across layers. New clips from ASS stay fixed by default.

In Motion, drag the handles or choose **Pick four corners** and click around the sign. Right-click to undo the last point. **Motion → Project history** lists saved tracks. Reapply a track at its original frames or align it to the start of the selection. **Delete and restore** asks for confirmation before deleting the track and restoring the original lines. In Blur, **Sample X (ASS)** and **Sample Y (ASS)** use the subtitle resolution.

Muxing reads the current subtitle events, including unsaved edits. Save changes to embedded fonts or graphics before muxing. To use only the chapters from another MKV, add the file, clear its track checkboxes and select it under **Chapters**. **Muxing → Open** and **Tagged release** open the same editor. For a tagged release, select one video track, one audio track and one ASS subtitle track. HP prepares a copy of the ASS, removes unused styles, comments and actor names, and writes the title and credit. It adds the group, title and CRC32 to the MKV filename and shows the SHA-256 after muxing. A successful tagged mux saves the group for next time. Both modes use the bundled MKVToolNix tools.

### Drawing

Open **Automation → Hephaestus → Automata → Drawing**. For a multicolor raster image, select **Compact palette (lossy)** and choose **Light**, **Medium** or **Strong**. Drawing derives the palette from the image. Drawing combines contours with the same color and opacity in one ASS event. A smaller palette can change shading or soften translucent edges. Compare the preview with the original and choose a lighter reduction if details disappear. Compact does not change SVG paths.

### Audio

- **Audio → Timing** previews timing changes and opens the review automatically. Apply the changes, go back to adjust the settings or cancel. **Manual correction** opens the timeline.
- **Audio → Tools** exports waveforms, signals, vocals and keyframe logs. You can keep editing in Aegisub while HP generates the files. This window never modifies subtitle lines.
- **Audio → Detect loud lines** analyzes the selection or all dialogue. Review the proposed changes to the `[SCREAM]` marker in Effect. Applying them leaves the times and text unchanged.

Aegisub waits while Timing or Detect loud lines is open. HP checks the affected lines and the project before applying changes. If the check fails, reopen the tool to use the current lines. Markers reflect the intervals analyzed. Run detection again if you retime marked lines or add dialogue.

**Lazy** uses a waveform. **Busy** uses voice and energy signals. Generate them from the selected audio track or import existing files. For Full Timing and Post-Timing, use the keyframes loaded in Aegisub, detect scene cuts or import a v1 log. Raw Timing uses voice boundaries only.

Empty dialogue lines with a positive duration are eligible. Full Timing and Post-Timing use the same minimum duration for short and long lines. The character count controls the reading speed warning.

FFmpeg decodes the default video track, excluding cover art. If none is marked as default, Hephaestus uses the first video track. Select the track open in Aegisub. CLI requests can set the zero-based `video_stream` index. The Rust detector writes scene cuts in Aegisub keyframe format v1. CUDA decoding falls back to CPU when unavailable. To display exported cuts in Aegisub, open the log from the Video menu.

Fast vocal separation uses MDX-Net with Rust and ONNX Runtime. Quality uses BS-RoFormer with Python and PyTorch. It reuses compiled audio routines in `%LOCALAPPDATA%\Kiterow\Hephaestus\cache\numba`. You can delete this folder when HP is closed. The next run rebuilds it. Audio includes Silero VAD for generating speech signals on the CPU. Mask supports CUDA and DirectML. Use `install --device cpu` for a CPU installation. The installer downloads the selected models from their publishers and checks their hashes.

## Build

Use Rust with the Windows x64 MSVC toolchain, the C++ build tools and the Windows SDK. In a developer PowerShell, set `HEPHAESTUS_RELEASE_PUBLIC_KEY` to the 64-digit hexadecimal public key of your Ed25519 signing pair. Run `.\build-native.ps1` to compile the application and the package builder. A native x64 MSVC build writes both executables to the Cargo target directory under `release`.

To package a release, run the commands below from the repository root with Python 3.13 x64. Set `$resources` to the active release directory of a full installation with CUDA. The recipes verify its native files, models and runtimes. The Aegisub recipe downloads the upstream build.

Set `$work` to an empty directory outside the repository, `$bin` to the Cargo directory containing the two compiled executables and `$signingKey` to your Ed25519 private key in PKCS#8 DER format. Set `$version` to the release version and `$releaseUrl` to the GitHub Releases download URL for its tag.

```powershell
python package_aegisub.py "$work/host"
python runtime_recipe.py "$work/timing.json" --installed $resources
python native_recipe.py "$work/recipe.json" --version $version --release-url $releaseUrl --resource-root $resources --components "$work/host/host.json" "$work/timing.json"
& "$bin/hephaestus-pack.exe" "$bin/hephaestus.exe" "$work/recipe.json" $signingKey "$work/release"
```

Attach every file in `$work/release` to the release for that tag. The executable carries the signed manifest and a BLAKE3 digest for each installed file.

The FFmpeg sources and build recipes for the bundled binaries are available from [FFmpeg](https://github.com/FFmpeg/FFmpeg/tree/8dca1586f468bfcbb78ae3ed618af1361d9f140a) and [FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds/tree/5031c6f1082414e53688d39e521849905071070d).

## License

Copyright © 2026 Kiterow. [MIT license](LICENSE).

This software is based in part on the work of the Independent JPEG Group. The installer places third-party notices in the `licenses` directory of the active release.
