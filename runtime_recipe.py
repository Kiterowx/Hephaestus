import argparse
import hashlib
import json
import shutil
import zipfile
from collections import defaultdict
from pathlib import Path, PurePosixPath


WHEELS = {
    "onnxruntime-1.24.4-cp313-cp313-win_amd64.whl": "3b6ba8b0181a3aa88edab00eb01424ffc06f42e71095a91186c2249415fcff93",
    "torch-2.10.0+cpu-cp313-cp313-win_amd64.whl": "b719da5af01b59126ac13eefd6ba3dd12d002dc0e8e79b8b365e55267a8189d3",
    "torchvision-0.25.0+cpu-cp313-cp313-win_amd64.whl": "783c8fc580bbfc159bff52f4f72cdd538e42b32956e70dffa42b940db114e151",
}
UVR = "https://github.com/TRvlvr/model_repo/releases/download/all_public_uvr_models/"
CONFIGS = "https://github.com/nomadkaraoke/python-audio-separator/releases/download/model-configs/"
VC_RUNTIME = ("msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll")
MODELS = (
    ("fast", "mdx-net.onnx", "UVR-MDX-NET-Inst_HQ_5.onnx", UVR, "811cb24095d865763752310848b7ec86aeede0626cb05749ab35350e46897000"),
    ("quality", "bs-roformer.ckpt", "model_bs_roformer_ep_317_sdr_12.9755.ckpt", UVR, "5b84f37e8d444c8cb30c79d77f613a41c05868ff9c9ac6c7049c00aefae115aa"),
    ("quality", "bs-roformer.yaml", "model_bs_roformer_ep_317_sdr_12.9755.yaml", CONFIGS, "2bfdd16c656bd9519aba757cc4f8834b7ede675eb1e00ec4772d74ae1c41af7f"),
)


def check(path, expected):
    with path.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != expected:
            raise ValueError(f"Checksum mismatch: {path.name}")
    return path


def runtime_file(path):
    parts = tuple(part.casefold() for part in path.parts)
    omitted = {
        "__pycache__", "__phello__", "test", "tests", "testdata", "_test_common", "fixtures",
        "benchmarks", "examples", "_examples", "test-examples", "demos", "include", "ensurepip",
    }
    if parts[0] == "scripts" or parts[-1] == "pyvenv.cfg":
        return False
    if path.name.casefold().startswith(("license", "copying", "notice", "copyright")):
        return True
    if omitted.intersection(parts) or any(p.startswith(".") and p != ".libs" for p in parts):
        return False
    name = "/" + "/".join(parts)
    filename = parts[-1]
    if name.endswith(("/torch/testing/_internal/__init__.py", "/torch/testing/_internal/logging_tensor.py")):
        return True
    if ("/torch/testing/_internal/" in name or "/onnx/backend/sample/" in name
            or "/onnxruntime/transformers/" in name or "/onnxruntime/tools/" in name):
        return False
    if any(folder in name for folder in (
        "/absl/testing/", "/numba/testing/", "/sympy/testing/", "/scipy/special/_precompute/",
        "/torch/_numpy/testing/", "/torch/distributed/rpc/_testing/", "/torch/utils/benchmark/op_fuzzers/",
    )):
        return False
    if name.endswith((
        "/lib/__hello__.py", "/lib/antigravity.py", "/lib/this.py",
        "/google/protobuf/internal/testing_refleaks.py", "/joblib/testing.py", "/numba/cuda/testing.py",
        "/numba/runtests.py", "/numpy/ma/testutils.py", "/numpy/testing/print_coercion_tables.py",
        "/scipy/linalg/_testutils.py", "/scipy/special/_mptestutils.py", "/scipy/special/_testutils.py",
        "/setuptools/command/test.py", "/sklearn/utils/_mocking.py", "/sklearn/utils/estimator_checks.py",
        "/sympy/utilities/pytest.py", "/sympy/utilities/runtests.py", "/sympy/utilities/tmpfiles.py",
        "/torch/_export/db/gen_example.py", "/torch/_functorch/benchmark_utils.py",
        "/torch/_inductor/mock_cache.py", "/torch/onnx/testing.py", "/torch/onnx/_internal/exporter/_testing.py",
    )):
        return False
    if "/scipy/ndimage/" in name and filename.startswith(("_ctest.", "_cytest.")):
        return False
    if filename == "conftest.py" and "/beartype/_conf/" not in name:
        return False
    if filename.startswith("test_") and not name.endswith("/torch/_inductor/test_operators.py"):
        return False
    if ("/cython/" in name and filename.startswith("test")
            or "/scipy/" in name and filename.startswith("_test_")
            or "/numpy/_core/" in name and "_tests." in filename):
        return False
    if name.endswith((".dll.a", "/libsamplerate-32bit.dll", "/libsamplerate.dylib", "/numba/core/datamodel/testing.py")):
        return False
    if "/onnxruntime/datasets/" in name and path.suffix == ".onnx":
        return False
    if "/sklearn/datasets/" in name and path.suffix != ".py" and {"data", "descr", "images"}.intersection(parts):
        return False
    if "/torch/share/cmake/" in name or name.endswith("/networkx/generators/atlas.dat.gz"):
        return False
    if "/audio_separator/" in name and path.name == "mixer.ckpt":
        return False
    if path.name in {"direct_url.json", "INSTALLER", "REQUESTED", "RECORD", "py.typed"}:
        return False
    if path.suffix == ".pyi" and "librosa" in parts:
        return True
    return path.suffix.lower() not in {".pyc", ".pyo", ".pyi", ".pdb", ".ipynb", ".lib", ".exp", ".whl"}


def variant(name):
    return name in {"functorch", "torch", "torchgen", "torchvision", "onnxruntime", "torchvision.libs"} or (
        name.endswith(".dist-info") and name.startswith(("torch-", "torchvision-", "onnxruntime-", "onnxruntime_gpu-"))
    )


def cpu_files(wheels, staging):
    for name, digest in WHEELS.items():
        with zipfile.ZipFile(check(wheels / name, digest)) as wheel:
            for entry in wheel.infolist():
                rel = PurePosixPath(entry.filename)
                if entry.is_dir() or not runtime_file(rel):
                    continue
                if rel.is_absolute() or ".." in rel.parts:
                    raise ValueError(f"Invalid wheel member: {rel}")
                source = staging.joinpath(*rel.parts)
                source.parent.mkdir(parents=True, exist_ok=True)
                with wheel.open(entry) as src, source.open("wb") as dst:
                    shutil.copyfileobj(src, dst, length=1024 * 1024)
                yield source, rel


def validate_inventory(files):
    expected = json.loads(Path(__file__).with_name("runtime-hashes.json").read_text(encoding="utf-8"))
    groups = defaultdict(hashlib.sha256)
    hashes = {}
    for entry in sorted(files, key=lambda item: item["path"]):
        path = Path(entry["source"])
        stat = path.stat()
        key = (stat.st_dev, stat.st_ino) if stat.st_ino else path
        if key not in hashes:
            with path.open("rb") as stream:
                hashes[key] = hashlib.file_digest(stream, "sha256").digest()
        group = groups[entry.get("pack", "upstream")]
        group.update(entry["path"].encode("utf-8") + b"\0" + hashes[key])
    for group in sorted(expected.keys() | groups.keys()):
        if group not in groups or groups[group].hexdigest() != expected.get(group):
            raise ValueError(f"Files differ from the release inventory: {group}")


def main():
    parser = argparse.ArgumentParser(description="Prepare the Windows timing and CUDA resource list.")
    parser.add_argument("output", type=Path)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--installed", type=Path, help="Resource directory of a full Windows release with CUDA.")
    source.add_argument("--providers", type=Path, help="Source directory containing CUDA and a private GPU separator runtime.")
    parser.add_argument("--cpu-wheels", type=Path)
    parser.add_argument("--staging", type=Path)
    parser.add_argument("--vc-runtime", type=Path, help="Directory containing the x64 Visual C++ runtime and its license.")
    args = parser.parse_args()
    if args.installed:
        if any((args.cpu_wheels, args.staging, args.vc_runtime)):
            parser.error("--installed uses the runtimes in the release directory.")
        args.providers = args.installed / "providers"
    elif not all((args.cpu_wheels, args.staging, args.vc_runtime)):
        parser.error("--providers requires --cpu-wheels, --staging and --vc-runtime.")
    files = []

    def add(source, path, pack=None, module="timing", **fields):
        entry = {"source": str(source.resolve(strict=True)), "path": path.as_posix(), "modules": [module], **fields}
        if pack:
            entry["pack"] = pack
        files.append(entry)

    base = PurePosixPath("providers/separator")
    models = args.providers / "separator/models"
    for notice in ("samplerate.txt", "vocal-models.txt"):
        add(Path(__file__).parent / "assets" / notice, PurePosixPath("licenses") / notice, "speech-runtime")
    for profile, target, original, url, digest in MODELS:
        source = models / profile / original
        if not source.is_file():
            source = models / profile / target
        add(check(source, digest), base / "models" / profile / target, url=url + original)

    site = PurePosixPath("Lib/site-packages")
    runtime = args.providers / "separator/runtime"
    libraries = runtime if args.installed else args.vc_runtime
    for name in VC_RUNTIME:
        add(libraries / name, base / "runtime" / name, "speech-runtime")
    notice = args.installed / "licenses/timing-runtime.rtf" if args.installed else libraries / "licenses/Visual-C++.rtf"
    add(notice, PurePosixPath("licenses/timing-runtime.rtf"), "speech-runtime")
    if not (runtime / "python313.dll").is_file() or not (runtime / site / "audio_separator").is_dir():
        raise ValueError("Supply a private CPython 3.13 environment with audio-separator.")
    for source in sorted(runtime.rglob("*")):
        rel = PurePosixPath(source.relative_to(runtime).as_posix())
        if not source.is_file() or rel.as_posix().lower() in VC_RUNTIME or not runtime_file(rel):
            continue
        if rel.parts[:2] == site.parts and len(rel.parts) > 2 and variant(rel.parts[2]):
            if args.installed:
                add(source, base / "runtime" / rel, "speech-cpu")
            else:
                add(source, base / "accelerator" / rel.relative_to(site), "speech-cuda")
        else:
            add(source, base / "runtime" / rel, "speech-runtime")

    if args.installed:
        accelerator = args.providers / "separator/accelerator"
        for source in sorted(accelerator.rglob("*")):
            rel = PurePosixPath(source.relative_to(accelerator).as_posix())
            if source.is_file() and rel.parts[0] != "notices" and runtime_file(rel):
                add(source, base / "accelerator" / rel, "speech-cuda")
    else:
        for source, rel in cpu_files(args.cpu_wheels, args.staging):
            add(source, base / "runtime" / site / rel, "speech-cpu")

    cuda = args.providers / "cuda"
    if not (cuda / "onnxruntime_providers_cuda.dll").is_file() or not (cuda / "LICENSES").is_dir():
        raise ValueError("Supply the Windows CUDA provider and its notices.")
    for source in sorted(cuda.rglob("*")):
        if source.parent == cuda and source.name.lower() in VC_RUNTIME:
            continue
        if source.is_file() and (source.suffix == ".dll" or source.parent == cuda / "LICENSES"):
            add(source, PurePosixPath("providers/cuda") / source.relative_to(cuda).as_posix(), "mask-cuda", "mask")
            if source.parent == cuda / "LICENSES":
                add(source, base / "accelerator/notices" / source.name, "speech-cuda")
    validate_inventory(files)
    args.output.write_text(json.dumps(files, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
