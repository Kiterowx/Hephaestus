import argparse
import os
import plistlib
import shutil
import struct
import subprocess
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def icon():
    ico = (ROOT / "assets/hephaestus.ico").read_bytes()
    tags = {16: b"icp4", 32: b"icp5", 64: b"icp6", 128: b"ic07", 256: b"ic08"}
    chunks = []
    for j in range(struct.unpack_from("<H", ico, 4)[0]):
        width, height, _, _, _, _, length, offset = struct.unpack_from("<BBBBHHII", ico, 6 + j * 16)
        if width != height or (width or 256) not in tags:
            continue
        data = ico[offset:offset + length]
        if len(data) != length or not data.startswith(b"\x89PNG\r\n\x1a\n"):
            raise ValueError("Expected a PNG in the ICO file")
        chunks.append(struct.pack(">4sI", tags[width or 256], length + 8) + data)
    if len(chunks) != len(tags):
        raise ValueError("Missing icon sizes")
    return struct.pack(">4sI", b"icns", sum(map(len, chunks)) + 8) + b"".join(chunks)


def main():
    parser = argparse.ArgumentParser(description="Build the Hephaestus application bundle for Apple Silicon.")
    parser.add_argument("bundle", type=Path, help="Directory from hephaestus-pack --bundle")
    parser.add_argument("destination", type=Path, help="New Hephaestus.app path")
    parser.add_argument("--launcher", action="store_true", help="Prepare desktop resources beside hephaestus-launch for a portable build")
    parser.add_argument("--packer", type=Path)
    parser.add_argument("--public-key")
    args = parser.parse_args()
    output = args.destination.absolute()
    if output.suffix != ".app" or os.path.lexists(output):
        parser.error("Select a new .app directory")
    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["workspace"]["package"]["version"]
    info = {
        "CFBundleName": "Hephaestus",
        "CFBundleDisplayName": "Hephaestus",
        "CFBundleIdentifier": "io.github.kiterowx.hephaestus",
        "CFBundlePackageType": "APPL",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundleExecutable": "hephaestus",
        "CFBundleIconFile": "Hephaestus.icns",
        "CFBundleVersion": version,
        "CFBundleShortVersionString": version,
        "LSMinimumSystemVersion": "14.0",
        "NSHighResolutionCapable": True,
    }
    if not args.launcher and not (args.packer and args.public_key):
        parser.error("Provide --packer and --public-key for an embedded installer")
    source = args.bundle / ("hephaestus-launch" if args.launcher else "hephaestus")
    with source.open("rb") as src:
        if src.read(8) != struct.pack("<II", 0xfeedfacf, 0x0100000c):
            parser.error("Expected an arm64 Mach-O executable")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        app = Path(tmp) / output.name
        contents = app / "Contents"
        resources = contents / "Resources"
        macos = contents / "MacOS"
        for directory in (resources, macos):
            directory.mkdir(parents=True)
        with (contents / "Info.plist").open("wb") as p:
            plistlib.dump(info, p)
        (resources / info["CFBundleIconFile"]).write_bytes(icon())
        program = macos / "hephaestus"
        shutil.copyfile(source, program)
        program.chmod(0o755)
        if not args.launcher:
            shutil.copyfile(args.bundle / "hephaestus.resources", macos / "hephaestus.resources")
            subprocess.run([args.packer.resolve(), "--verify", program, args.public_key], check=True)
        app.rename(output)


if __name__ == "__main__":
    main()
