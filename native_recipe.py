import argparse
import hashlib
import json
from pathlib import Path


PETZKU_MODULES = "https://raw.githubusercontent.com/petzku/Aegisub-Scripts/4d22880da5761b3f9df6e7932bcb3e362192b4f8/modules/"


def main():
    parser = argparse.ArgumentParser(description="Prepare the resource list for hephaestus-pack.")
    parser.add_argument("output", type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--resource-root", required=True, type=Path)
    parser.add_argument("--release-url", required=True)
    parser.add_argument("--components", required=True, type=Path, nargs="+")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent
    files = []

    def add(source, path, modules=(), pack=None, url=None):
        entry = {"source": str(source.resolve(strict=True)), "path": path, "modules": list(modules)}
        if pack:
            entry["pack"] = pack
        if url:
            entry["url"] = url
        files.append(entry)

    lua = root / "integrations/aegisub"
    for name in ("AssContext.lua", "Automatons.lua", "Core.lua",
                 "MotionEngine.lua", "PyBridge.lua", "ShapeOptimizer.lua", "Timing.lua", "UI.lua"):
        add(lua / "include/kite" / name, "automation/include/kite/" + name)
    add(lua / "autoload/kite.Hephaestus.lua", "automation/autoload/kite.Hephaestus.lua")
    add(root / "LICENSE", "licenses/Hephaestus.txt")
    for notice in ("libjpeg-turbo.txt", "image-libraries.txt"):
        add(root / "assets" / notice, "licenses/" + notice)
    groups = json.loads((root / "native-resources.json").read_text(encoding="utf-8"))
    for group in groups:
        for name, digest in group["sha256"].items():
            source = args.resource_root / name
            with source.open("rb") as stream:
                actual = hashlib.file_digest(stream, "sha256").hexdigest()
            if actual != digest:
                raise ValueError(f"Checksum mismatch: {name}")
            pack = group.get("pack")
            if name.startswith("licenses/") and pack in {"mask-selection", "background", "speech-detection"}:
                pack = None
            url = None
            if name.startswith("automation/include/petzku/"):
                url = PETZKU_MODULES + name.removeprefix("automation/include/")
            add(source, name, group["modules"], pack, url)
    for component in args.components:
        entries = json.loads(component.read_text(encoding="utf-8-sig"))
        files.extend(entries)
    manifest = {"version": args.version, "base_url": args.release_url, "files": files}
    args.output.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
