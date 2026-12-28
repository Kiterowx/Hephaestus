# Hephaestus 2.4.0

![Hephaestus](assets/hephaestus.svg)

Hephaestus adds seven tools for typesetting, timing and muxing to Aegisub. The Automation files are shared by Windows, Linux and macOS. Each platform has its own native application.

| Tool    | What it does                                                                       |
| ------- | ---------------------------------------------------------------------------------- |
| Drawing | Convert images, SVG files and image sequences into ASS drawings.                   |
| Mask    | Select a surface, mask a sign and reconstruct the background behind it.            |
| Motion  | Track a region of the video and apply its motion to selected subtitle lines.       |
| Warp    | Adjust a sign's perspective or mesh across layers and restore its original events. |
| Audio   | Time dialogue, analyze speech, isolate vocals and export waveforms or keyframes.   |
| Blur    | Sample the video to match a sign's blur to its surroundings.                       |
| Muxing  | Combine video, audio, subtitles, chapters, fonts and other attachments in an MKV.  |

## Install offline

Use the package for your operating system and a 64-bit Aegisub with LuaJIT and Automation 4. Hephaestus includes its Lua modules, media tools, CPU runtime and Fast model. It works with or without DependencyControl. The editor, Quality weights and NVIDIA provider are separate.

| Platform | Launcher in `Hephaestus/` | Requirements |
| --- | --- | --- |
| Windows x64 | `Hephaestus.exe` | Windows 10 version 1703 or later, or Windows 11. Direct3D 11 with feature level 10.1 or later and structured buffers |
| Linux x64 | `./Hephaestus` | glibc 2.35+, libstdc++, zlib, GMP, GLib, XCB, XKB, a UTF-8 locale, Vulkan and an X11 or Wayland session |
| macOS arm64 | `Hephaestus.app` | Apple Silicon, macOS 14+, Metal and an arm64 editor |

For text outlines on Unix, provide Pango with Cairo, FreeType and Fontconfig. On Linux, the bundled libass also needs FriBidi and HarfBuzz. Keep the executable permissions when extracting on Linux and macOS.

On Linux the file chooser uses `xdg-desktop-portal` and a desktop backend such as `xdg-desktop-portal-gtk`. If the chooser is unavailable, merge the portable folders or use the command line. The installer and model imports work offline with either method.

### Copy into Aegisub

1. Close Aegisub. Back up any local changes. Extract the package to a writable folder.
2. Copy the **Hephaestus** folder and merge the **automation** folder into the same destination. Keep the editor's other scripts and its `config.json`. The result should look like this.

```text
Aegisub/
  automation/autoload/kite.Hephaestus.lua
  Hephaestus/
    native.json
    releases/portable/
```

3. Start Aegisub. Open **Automation → Hephaestus → Automata** for the tools or **Hephaestus → Manage** for settings and diagnostics.

Use the folder containing `aegisub.exe` for a writable Windows installation, including a portable editor. For a protected installation, see the external folder option below. On Linux use the editor's Automation profile (often `~/.aegisub`) or the directory of a portable build that loads `automation/autoload` beside its executable. On macOS use the editor profile, usually `~/Library/Application Support/Aegisub`. Keep both application bundles intact. If you use a different profile, check `?user` in Aegisub.

Hephaestus keeps settings, caches and optional models in its own folder. A normal Aegisub installation still manages its own user profile. Keep only one active `kite.Hephaestus.lua`. Install and update the launcher with the Hephaestus package. The [Kite scripts](https://github.com/Kiterowx/Kite-Aegisub-Scripts) keep their own shared modules.

### Check a portable copy on Linux

Extract the ZIP with `unzip` on a filesystem that allows execution. From the directory containing both `Hephaestus` and `automation`, run the following command.

```sh
./Hephaestus/Hephaestus doctor --device cpu --aegisub "$PWD"
```

Check the top-level `ready` value and the details under `checks`. If Aegisub is installed elsewhere and detection fails, set `HEPHAESTUS_AEGISUB` to the absolute path of its executable. Omit `--aegisub "$PWD"` to check the package alone.

On a minimal Debian 13 system, install `libatomic1` if GLib cannot load `libatomic.so.1`. If MKVToolNix reports a locale error, use an installed UTF-8 locale listed by `locale -a`. After the checks pass, open the tools from Aegisub to confirm that the editor loads the same copy.

### Use a separate folder

If the editor folder is read-only, extract both folders to a writable location. In Aegisub's preferences, open **Automation → Auto-load path**. Preserve the existing entries, append `|` followed by the full path to the new `automation/autoload` directory and restart the editor. Keep a single active launcher. Update this entry when moving the package. The path setting belongs to Aegisub. Hephaestus keeps its files under the new location. Open **Hephaestus → Manage** from that editor to check the running copy. If you open the installer separately and have multiple editors, use `HEPHAESTUS_AEGISUB` to select the executable for that session.

### Install selected tools or update

Open the launcher in a **fresh copy** of the complete package. Choose **Install → Choose Aegisub folder**, check the proposed installation folder and choose the tools or **Install all**. For an update, select the same destination and use **Update installed** or **Update all**. Close Aegisub before replacing files. Use **Check → Check installed** after installation.

The installer checks signed local resources and updates the program, launcher, macros and private dependencies together. It preserves settings and imported models. If the launcher has local changes, back them up and compare them with the incoming version. A partial installation needs the complete package to add missing tools. Keep the original bundle until the new version works.

On a portable copy, you can also merge both folders from a new package with the editor closed. Back up `Hephaestus/config` and `Hephaestus/providers` and keep them when merging. Use the installer for managed updates and integrity checks. A file manager that replaces directories instead of merging them may remove unrelated files.

### Upgrading from 2.2.0 or 2.2.1 on Windows

Close Aegisub and back up your profile. Open the new package, choose your existing Aegisub profile and confirm that the destination matches your current Hephaestus folder. Use **Update installed**. The installer keeps the previous release and its resources, copies tool preferences and reuses the Quality model if its checksum matches. If the file is missing or damaged, import a valid copy in **Settings**. For NVIDIA inference, import the CUDA provider for this version.

Run **Check → Check installed** and open the tools in Aegisub before archiving the old release. Keep the active folder listed in `native.json`, the new `config` and `providers` folders, and the profile's `Hephaestus/location.txt` file. If an update stops midway, restart the same installer and select the same destination.

The CLI uses the same offline installer. For example, on Linux with an existing `~/.aegisub` profile, run these commands from the extracted package.

```sh
./Hephaestus/Hephaestus install --aegisub "$HOME/.aegisub" --modules timing,blur --vocals fast --device cpu
./Hephaestus/Hephaestus doctor --aegisub "$HOME/.aegisub" --device cpu
```

Use `--modules all` for the full set. The `--offline` flag remains valid for older commands. Without `--aegisub`, `doctor` checks the local release and skips editor detection. On macOS the command is `Hephaestus/Hephaestus.app/Contents/MacOS/hephaestus`. On Windows use `Hephaestus\Hephaestus.exe`. Set `HEPHAESTUS_AEGISUB` to the full path of a compatible editor if automatic detection fails.

### Video compatibility

Aegisub builds with `get_frame` supply pixels directly. For builds without this API, Blur, Mask and Warp can read frames from a local file through FFmpeg. Use a single video stream matching the editor dimensions. External timecodes, custom video filters, rotations or a different color conversion can change which pixels the tool sees. Use a build with frame access, such as [migration06-01](https://github.com/arch1t3cht/Aegisub/releases/tag/migration06-01), when the editor preview is the reference. Reading a late frame from the file can take longer.

Use a short installation path without semicolons. Some Windows file systems disable short names and some third-party Lua loaders treat semicolons as path separators.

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

**Fast** uses MDX-Net Inst HQ 5. **Quality** uses BS-RoFormer 317. Both run with Rust and ONNX Runtime. Silero VAD runs on the CPU. Neither profile requires Python or PyTorch.

To add Quality, install Audio and use **Settings → Import model** with the [original checkpoint](assets/vocal-models.txt) or run `import-model FILE`. The importer verifies the SHA-256 digest and keeps one copy for all releases. The graph reads the verified weights directly. It does not interpret Python objects. If copying the files manually, use `Hephaestus/providers/separator/models/quality/bs-roformer.ckpt`.

Mask and vocal separation use up to four CPU inference threads by default. Set `HEPHAESTUS_INFERENCE_THREADS=2` before opening the editor to reserve more CPU time for other work. The setting accepts values from 1 to 32 and respects the number of available processors. Quality skips inference on all-zero windows and retains the overlap weights. Floating-point results can differ across inference engines and devices.

For NVIDIA inference on Windows or Linux, choose **Settings → Import CUDA folder** or use `import-cuda DIRECTORY` with the matching ONNX Runtime 1.24.4 provider. The three libraries belong in `Hephaestus/providers/cuda`. The system needs a compatible NVIDIA driver, CUDA 12 and cuDNN 9. Use your existing installation or place the runtime libraries in `Hephaestus/providers/nvidia`. To reuse another location, set `HEPHAESTUS_CUDA_BIN` to a list of absolute library directories before launching the editor. Separate them with `;` on Windows or `:` on Linux. Keep the versioned filenames, symlinks on Linux and the cuDNN components together.

Choose **Auto** for CPU fallback or **CUDA** to require GPU inference. Motion uses the NVIDIA driver directly. Model inference on macOS uses the CPU.

### Muxing

**Open** and **Tagged release** use the bundled MKVToolNix tools. Muxing reads unsaved subtitle edits. Save changes to embedded fonts or graphics first. To copy only the chapters from another MKV, add it, clear its track checkboxes and select it under **Chapters**.

For a tagged release, select one video track, one audio track and one ASS subtitle track. Hephaestus removes unused styles, comments and actor names from a copy of the ASS and writes the title and credit. The MKV filename includes the group, title and CRC32. After muxing, Hephaestus shows the SHA-256 and remembers the group.

## Build

Follow the [native build and offline packaging guide](docs/BUILD.md). The package builder reads the [per-platform locks](assets/offline), reviewed local files and the Automation sources under `integrations/aegisub`. The [source list](assets/offline-sources.txt) records third-party provenance.

## License

Copyright © 2026 Kiterow. [MIT license](LICENSE).

This software is based in part on the work of the Independent JPEG Group. The installer places third-party notices in the `licenses` directory of the active release.
