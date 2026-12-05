import hashlib
import importlib.metadata as metadata
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path


home = Path(sys.argv[1]).resolve(strict=True)
site = Path(sys.argv[2]).resolve()
models = json.loads(sys.argv[3]) or {}
providers = home / "providers"


def destination(path):
    relative = path.relative_to(home)
    current = home
    for part in relative.parts:
        current /= part
        try:
            attributes = current.lstat().st_file_attributes
        except FileNotFoundError:
            break
        if attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"Provider path is a reparse point: {current}")
    return path


def copy_file(source, target):
    target.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.link(source, target)
    except FileExistsError:
        raise
    except OSError:
        if shutil.disk_usage(target.parent).free < source.stat().st_size:
            raise OSError(f"Insufficient disk space for {source.name}.")
        shutil.copyfile(source, target)


def install_component(target, build, verify):
    destination(target)
    if target.exists():
        verify(target)
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        stage = Path(tmp) / target.name
        stage.mkdir()
        build(stage)
        verify(stage)
        stage.rename(target)


def runtime_files():
    sys.path.append(str(site))
    from packaging.requirements import Requirement
    from packaging.utils import canonicalize_name

    installed = {canonicalize_name(d.metadata["Name"]): d for d in metadata.distributions(path=[str(site)])}
    extra = "gpu" if "onnxruntime-gpu" in installed else "cpu"
    pending = [Requirement(f"audio-separator[{extra}]"), Requirement("torch")]
    used = {}
    files = {}
    while pending:
        req = pending.pop()
        name = canonicalize_name(req.name)
        extras = req.extras | {""}
        if name in used and extras <= used[name]:
            continue
        dist = installed[name]
        used[name] = extras | used.get(name, set())
        for expression in dist.requires or ():
            dep = Requirement(expression)
            if dep.marker is None or any(dep.marker.evaluate({"extra": e}) for e in used[name]):
                pending.append(dep)
        if not dist.files:
            raise ValueError(f"Missing file inventory for {name}.")
        for entry in dist.files:
            rel = Path(entry)
            if rel.anchor or ".." in rel.parts or "__pycache__" in rel.parts or rel.suffix == ".pyc":
                continue
            source = site / rel
            if source.is_file():
                files[Path("Lib/site-packages") / rel] = source
    base = Path(sys.base_prefix).resolve(strict=True)
    for source in base.iterdir():
        if source.is_file() and (source.name in {"python.exe", "pythonw.exe", "LICENSE.txt"} or source.suffix.lower() in {".dll", ".zip", ".pyd"}):
            files[source.name] = source
    for first in ("DLLs", "Lib"):
        for directory, children, names in os.walk(base / first):
            children[:] = [n for n in children if n not in {"site-packages", "__pycache__"}]
            for n in names:
                if not n.endswith(".pyc"):
                    source = Path(directory, n)
                    files[source.relative_to(base)] = source
    return files


def build_runtime(stage):
    files = runtime_files()
    volumes = {}
    for source in files.values():
        info = source.stat()
        size, sample = volumes.get(info.st_dev, (0, source))
        volumes[info.st_dev] = (size + info.st_size, sample)
    needed = 0
    for size, sample in volumes.values():
        probe = stage / ".link"
        try:
            os.link(sample, probe)
        except OSError:
            needed += size
        else:
            probe.unlink()
    if needed > shutil.disk_usage(stage).free:
        raise OSError("Insufficient disk space to preserve the vocal provider.")
    for rel, source in files.items():
        copy_file(source, stage / rel)


def check_runtime(root):
    code = """from pathlib import Path
import sys, torch, onnxruntime, audio_separator
from audio_separator.separator import Separator
root = Path(sys.executable).resolve().parent
if Path(sys.prefix).resolve() != root or any(not Path(m.__file__).resolve().is_relative_to(root) for m in (torch, onnxruntime, audio_separator)):
    raise RuntimeError("The vocal provider still depends on the previous runtime.")
torch.ones(1).item()
"""
    subprocess.run([destination(root / "python.exe"), "-I", "-B", "-X", "utf8", "-c", code], check=True)


def build_cuda(stage):
    capi = site / "onnxruntime/capi"
    for n in ("onnxruntime.dll", "onnxruntime_providers_shared.dll", "onnxruntime_providers_cuda.dll"):
        copy_file(capi / n, stage / n)
    folders = [site / "torch/lib", *sorted((site / "nvidia").glob("*/bin")), capi]
    for folder in folders:
        for source in folder.glob("*.dll"):
            if source.name.lower().startswith(("cudart", "cublas", "cufft", "cudnn")) and not (stage / source.name).exists():
                copy_file(source, stage / source.name)
    for n in ("LICENSE", "ThirdPartyNotices.txt"):
        source = site / "onnxruntime" / n
        if source.is_file():
            copy_file(source, stage / "LICENSES" / ("ONNX-Runtime-" + n))
    for folder in [*site.glob("nvidia*.dist-info"), *site.glob("torch-*.dist-info")]:
        for source in folder.rglob("*"):
            if source.is_file() and any(s in source.name.lower() for s in ("license", "notice", "eula", "acknowledg")):
                copy_file(source, stage / "LICENSES" / folder.name / source.relative_to(folder))


def check_cuda(root):
    names = ("onnxruntime.dll", "onnxruntime_providers_shared.dll", "onnxruntime_providers_cuda.dll",
             "cudart64_*.dll", "cublas64_*.dll", "cublasLt64_*.dll", "cufft64_*.dll", "cudnn64_*.dll")
    for pattern in names:
        files = list(root.glob(pattern))
        if not files:
            raise FileNotFoundError(f"Missing CUDA provider library: {pattern}")
        for file in files:
            with destination(file).open("rb") as stream:
                if stream.read(2) != b"MZ":
                    raise ValueError(f"Invalid CUDA library: {file.name}")


def preserve_models():
    for mode, names in (
        ("fast", ("UVR-MDX-NET-Inst_HQ_5.onnx",)),
        ("quality", ("model_bs_roformer_ep_317_sdr_12.9755.ckpt", "model_bs_roformer_ep_317_sdr_12.9755.yaml")),
    ):
        default = home / "models/audio"
        folders = [default / mode, default]
        if models.get(mode):
            configured = Path(models[mode])
            if not configured.is_absolute():
                raise ValueError(f"Expected an absolute path for the {mode} vocal models.")
            folders = [configured, configured / mode, *folders]
        sources = {}
        for name in names:
            source = next((folder / name for folder in folders if (folder / name).is_file()), None)
            if source is not None:
                sources[name] = source
        if not sources:
            continue
        def build(stage):
            for name, source in sources.items():
                copy_file(source, stage / name)
        def verify(root):
            for name, original in sources.items():
                target = destination(root / name)
                if not target.is_file() or not target.stat().st_size:
                    raise ValueError(f"Missing vocal model: {name}")
                if not target.samefile(original):
                    with target.open("rb") as a, original.open("rb") as b:
                        if target.stat().st_size != original.stat().st_size or hashlib.file_digest(a, "sha256").digest() != hashlib.file_digest(b, "sha256").digest():
                            raise ValueError(f"A different vocal model already exists: {name}")
        target = destination(providers / "separator/models" / mode)
        if target.is_dir():
            missing = [name for name in sources if not destination(target / name).exists()]
            if missing:
                with tempfile.TemporaryDirectory(dir=target) as tmp:
                    for name in missing:
                        src = sources[name]
                        if not src.stat().st_size:
                            raise ValueError(f"Empty vocal model: {name}")
                        copy_file(src, Path(tmp) / name)
                    for name in missing:
                        try:
                            (Path(tmp) / name).rename(target / name)
                        except FileExistsError:
                            pass
            verify(target)
        else:
            install_component(target, build, verify)


if (site / "audio_separator").is_dir():
    install_component(providers / "separator/runtime", build_runtime, check_runtime)
if (site / "onnxruntime/capi/onnxruntime_providers_cuda.dll").is_file():
    install_component(providers / "cuda", build_cuda, check_cuda)
preserve_models()
