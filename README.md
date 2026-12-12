# Hephaestus 2.2.1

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

Hephaestus requires 64-bit Windows 10 (version 1803 or later) or Windows 11. The interface requires Direct3D 11 with feature level 10.1 or higher and structured buffer support, even in CPU mode. The installer uses the Windows copy of `curl.exe` for downloads.

1. Close Aegisub and run [hephaestus.exe](https://github.com/Kiterowx/Hephaestus/releases/latest) from the Windows account you use for subtitling.
2. Choose **Download Aegisub** for the bundled editor or **Use existing copy** for a 64-bit build with LuaJIT, Lua 5.2 compatibility, MoonScript and access to video frame pixels.
3. Select the tools you need. For vocal separation, add **Fast** or **Quality** under **Vocal separation**.
4. Check the download size and free space, then click **Install selected**. To install every tool and both vocal profiles, click **Install all**.
5. When installation finishes, choose **Open Aegisub**. The tools appear under **Automation → Hephaestus → Automata**.

The default installation folder is `%LOCALAPPDATA%\Kiterow\Hephaestus`. Use short, local paths without symbolic links or junctions. The installer adds the macro to `automation/autoload` and its modules to `automation/include` in the selected Aegisub profile. The [Kite scripts](https://github.com/Kiterowx/Kite-Aegisub-Scripts) use the same modules. Keep one copy of each module in that profile.

### Portable Aegisub

Use the same installer. Click **Choose Aegisub profile** and select the folder containing `aegisub.exe` and `config.json`. Choose **Use existing copy**, then **Choose installation folder** to place Hephaestus alongside the editor. **Download Aegisub** switches back to the standard profile.

For example, this PowerShell command installs Blur for a portable copy of Aegisub.

```powershell
.\hephaestus.exe install --host existing --aegisub "D:\Fansub\Aegisub" --home "D:\Fansub\Hephaestus" --modules blur --device cpu
```

The profile stores the absolute installation path in `config/kite.Automatons.json`. If the drive letter or folder changes, run the installer again with both new paths. Open **Check → Check installed** to verify the link. If you selected external vocal models, check their paths in **Settings**.

### Updates and diagnostics

Close Aegisub, run the new installer and select the same profile and installation folder. Keep your current selection and choose **Update installed**. If you already have all seven tools and both vocal profiles, the button reads **Update all**. The installer downloads missing or changed files. To resume an interrupted download, rerun the installer with the same destination.

In Aegisub, **Automation → Hephaestus → Manage** opens the installer. **Check installed** checks the selected profile and installed tools. **Settings** lets you choose the compute device, vocal models and separation runtime.

From PowerShell, use `install --modules timing` for Audio and add `--vocals fast`, `--vocals quality` or `--vocals fast,quality` for vocal separation. Use `--device cpu` to skip CUDA downloads. To start a portable editor, run `.\hephaestus.exe open-aegisub --aegisub "D:\Fansub\Aegisub"`.

For diagnostics, run `doctor --home <installation-folder> --aegisub <profile-folder>` with the active executable in `releases/<release>/bin`. Look up `release` in `native.json`. Omitting `--aegisub` skips the profile check. Commands that write JSON reports with `--output` require a new file path.

## Use

Select the subtitle lines you want to edit and open the video for tools that use frames. Apply changes in the tool window. **Edit → Undo** restores the previous subtitle events.

### Drawing

For multicolor images, choose **Compact palette (lossy)** and select **Light**, **Medium** or **Strong**. Drawing derives the palette from the image and groups contours with the same color and opacity into one ASS event. If the preview loses shading or edge detail, try a lighter reduction. Compact leaves SVG paths unchanged.

### Mask

Choose **Magnetic lasso** and click along an edge to place anchors. Press Enter to finish. Use **Correct edge** to redraw part of the boundary.

**Surface detection** enables ink removal and background reconstruction. Choose **Find inside clip** to limit detection to the current line's clip or **Use whole clip** to restore the entire area. If a line belongs to Motion or Warp, **Repair patch** keeps the linked line and inserts the patch after it.

### Motion

Drag the handles or choose **Pick four corners** and click around the sign. Right-click to undo the last point.

In **Motion → Project history**, reapply a track at its original frames or align it to the start of the selection. The list includes tracks saved for the current ASS file and tracks linked to its lines. **Delete and restore** removes the track and restores the original lines after confirmation. To remove tracking from a selection, include every fragment of each original line. Keep the ASS file and its AutoMotion Library folder together when moving a project.

### Warp

Select **Texture** and Alt-click a glyph to edit it individually. Scale around the pivot without moving the mesh, or unlock **Aspect** to adjust each axis separately. Click a slider's number to enter an exact value. New ASS clips stay fixed by default. Enable **Deform clips** to make them follow the surface across layers.

### Blur

Click a textured part of the sign and choose **Measure**. **Sample X (ASS)** and **Sample Y (ASS)** use subtitle coordinates. **Radius** uses video pixels. The default **Continuous** mode measures each frame with a radius of 60 pixels. Preview the curve and choose **Apply** to vary ASS `\blur` over time. The blur spreads equally in all directions.

The sample follows `\move` unless a vector clip sets the starting point. Use **Import track** or **Paste track** to follow a Motion JSON track or After Effects keyframes. For After Effects, use Position with optional Scale and Rotation, or supply all four Corner Pin points.

### Audio

- **Timing** opens a review of the proposed changes. Apply them, adjust the settings or choose **Manual correction** to open the timeline.
- **Tools** exports waveforms, signals, vocals and keyframe logs while you edit in Aegisub.
- **Detect loud lines** checks the selection or all dialogue. Review the proposed `[SCREAM]` markers in Effect. Applying them leaves text and times unchanged. Run detection again after retiming lines or adding dialogue.

Aegisub waits while Timing or Detect loud lines is open. If the project or affected lines have changed, reopen the tool.

**Lazy** uses a waveform. **Busy** uses voice and energy signals. Generate these from the selected audio track or import existing files. **Raw Timing** uses voice boundaries. **Full Timing** and **Post-Timing** can use keyframes from Aegisub, detected scene cuts or an imported v1 log. Both apply the same minimum duration regardless of line length. Character count affects the reading speed warning. Empty dialogue lines qualify if their duration is positive.

For scene cuts, choose the video track open in Aegisub. FFmpeg uses the default video track or the first one if none is marked. It skips cover art. CLI requests can set the zero-based `video_stream` index. Decoding falls back to CPU if CUDA is unavailable. Open the exported v1 log from Aegisub's Video menu.

**Fast** uses MDX-Net with ONNX Runtime. **Quality** uses BS-RoFormer with Python and PyTorch. The installer downloads the [vocal models](assets/vocal-models.txt) from their publishers and checks their hashes. Quality caches compiled routines in `%LOCALAPPDATA%\Kiterow\Hephaestus\cache\numba`, including with a portable editor. You can delete this folder while Hephaestus is closed. The next run rebuilds it. Silero VAD generates speech signals on the CPU.

### Muxing

**Open** and **Tagged release** use the bundled MKVToolNix tools. Muxing reads unsaved subtitle edits. Save changes to embedded fonts or graphics first. To copy only the chapters from another MKV, add it, clear its track checkboxes and select it under **Chapters**.

For a tagged release, select one video track, one audio track and one ASS subtitle track. Hephaestus removes unused styles, comments and actor names from a copy of the ASS and writes the title and credit. The MKV filename includes the group, title and CRC32. After muxing, Hephaestus shows the SHA-256 and remembers the group.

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
