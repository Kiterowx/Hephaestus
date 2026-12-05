import argparse
import hashlib
import io
import json
import shutil
import struct
import subprocess
import tempfile
import urllib.request
import zipfile
from pathlib import Path


TAG = "migration06-01"
REPO = "https://github.com/arch1t3cht/Aegisub"
ARCHIVE = f"{REPO}/releases/download/{TAG}/Windows.MSVC.Release.-.portable.zip"
ARCHIVE_HASH = "a0417ee80c286531f368be7f708770e4ee74c4657b329e62a59c2ea7e3e10d1c"
HOST_DLLS = ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll")
INFERENCE_DLLS = (*HOST_DLLS, "msvcp140_1.dll")
NOTICES = (
    ("Aegisub.txt", "LICENCE", "dac4a32575f6272a1285e03e957d5f67cd8682db717cab92d83c55a9dadbe748"),
    ("Components.txt", "packages/win_installer/license.txt", "084229c88bcf0f8b882b3cb4ca8e5364913133155f71cc2a8af2b6e72af5e385"),
    ("CSRI.txt", "subprojects/csri/LICENSE", "9f26c55deeae479551fe497638a17b331fcc510feef7afeb5cc5490962730b8b"),
)


def fetch(local, url, digest):
    if local:
        data = local.read_bytes()
    else:
        with urllib.request.urlopen(url, timeout=90) as response:
            data = response.read()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError(f"Checksum mismatch for {url}")
    return data


def runtime_files(bundle, work):
    cabinets = []
    start = 0
    while (index := bundle.find(b"MSCF", start)) >= 0:
        start = index + 4
        if bundle[index + 24:index + 26] != bytes((3, 1)):
            continue
        size = struct.unpack_from("<I", bundle, index + 8)[0]
        if size < 36 or index + size > len(bundle):
            continue
        path = work / f"{index}.cab"
        path.write_bytes(bundle[index:index + size])
        cabinets.append(path)
        start = index + size
    header, packages = cabinets
    expand = Path(shutil.which("expand.exe") or "")
    if not expand.is_file():
        raise FileNotFoundError("Windows expand.exe is required.")

    def extract(cab, name):
        subprocess.run([expand, f"-F:{name}", cab, work], check=True, stdout=subprocess.DEVNULL)
        return work / name

    yield "licenses/Visual-C++.rtf", extract(header, "u4").read_bytes()
    runtime = extract(packages, "a12")
    for dll in (*INFERENCE_DLLS, "vcomp140.dll"):
        yield dll, extract(runtime, dll + "_amd64").read_bytes()


def main():
    parser = argparse.ArgumentParser(description="Prepare the Aegisub host for a Windows release.")
    parser.add_argument("build", type=Path)
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--notices", type=Path)
    args = parser.parse_args()
    root = args.build.resolve()
    root.mkdir(parents=True, exist_ok=True)
    files = []

    def store(path, data):
        path.parent.mkdir(parents=True, exist_ok=True)
        same = False
        if path.is_file():
            with path.open("rb") as previous:
                same = hashlib.file_digest(previous, "sha256").digest() == hashlib.sha256(data).digest()
        if not same:
            path.write_bytes(data)

    def save(name, data):
        path = root / "files" / name
        store(path, data)
        files.append(dict(source=str(path), path=f"aegisub/{name}", modules=[], pack="aegisub"))

    with zipfile.ZipFile(io.BytesIO(fetch(args.archive, ARCHIVE, ARCHIVE_HASH))) as outer:
        [archive] = outer.namelist()
        with zipfile.ZipFile(io.BytesIO(outer.read(archive))) as host:
            for member in host.infolist():
                name = member.filename.removeprefix("aegisub-portable/")
                if member.is_dir() or name == "config.json" or name.startswith(("automation/tests/", "automation/demos/")):
                    continue
                data = host.read(member)
                if name == "Microsoft.CRT/VC_redist.x64.exe":
                    with tempfile.TemporaryDirectory(dir=root) as work:
                        for dll, content in runtime_files(data, Path(work)):
                            source = root / "crt" / dll
                            store(source, content)
                            if dll in HOST_DLLS or dll.startswith("licenses/"):
                                save(dll, content)
                            if dll in INFERENCE_DLLS:
                                files.append(dict(source=str(source), path="libs/" + dll, modules=["mask", "timing"], pack="inference"))
                                files.append(dict(source=str(source), path="providers/cuda/" + dll, modules=["mask"], pack="mask-cuda"))
                            elif dll.startswith("licenses/"):
                                files.append(dict(source=str(source), path=dll, modules=["mask", "timing", "muxing"]))
                else:
                    save(name, data)
    for name, upstream, digest in NOTICES:
        url = f"https://raw.githubusercontent.com/arch1t3cht/Aegisub/{TAG}/{upstream}"
        save("licenses/" + name, fetch(args.notices / name if args.notices else None, url, digest))
    files.sort(key=lambda entry: entry["path"])
    (root / "host.json").write_text(json.dumps(files, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
