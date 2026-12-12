import hashlib
import logging
import os
import subprocess
from contextlib import contextmanager, nullcontext
from pathlib import Path
import sys
import time

MODELS = {
    'quality': ('bs-roformer.ckpt', 'model_bs_roformer_ep_317_sdr_12.9755.ckpt'),
}
CHUNK_SECONDS = 600
OVERLAP_SECONDS = 4
GUARD_SECONDS = 1


def _report(fraction, label):
    if os.environ.get('HEPHAESTUS_VOCAL_PROGRESS') == '1':
        print(f'@progress\t{fraction}\t{label}', flush=True)


@contextmanager
def _model_windows(separator, report):
    if os.environ.get('HEPHAESTUS_VOCAL_PROGRESS') != '1':
        yield
        return
    module = sys.modules.get(type(getattr(separator, 'model_instance', None)).__module__)
    original = getattr(module, 'tqdm', None)
    if original is None:
        yield
        return

    def measured(items, *args, **kwargs):
        windows = original(items, *args, **kwargs)
        total = getattr(windows, 'total', None)
        last = 0.0
        if total:
            report(0, total)
        for done, window in enumerate(windows, 1):
            yield window
            now = time.monotonic()
            if total and (done == total or now - last >= 0.25):
                report(done, total)
                last = now

    module.tqdm = measured
    try:
        yield
    finally:
        module.tqdm = original


def _roformer_inverse_length(torch, frames, fft, hop):
    class InverseLength(torch.overrides.TorchFunctionMode):
        def __torch_function__(self, func, types, args=(), kwargs=None):
            kwargs = kwargs or {}
            if (func is torch.istft and kwargs.get('n_fft') == fft
                    and kwargs.get('hop_length') == hop and 'length' not in kwargs):
                kwargs = dict(kwargs, length=frames)
            return func(*args, **kwargs)

    return InverseLength()


def _cuda_fallback(error, loading=False):
    if isinstance(error, SystemExit):
        error = error.__context__
    message = str(error).lower()
    if getattr(error, 'winerror', None) == 1455 or 'error 1455' in message or 'paging file' in message:
        return False
    if any(code in message for code in (
        'cuda out of memory', 'cuda error: out of memory',
        'cudaerrormemoryallocation', 'cudnn_status_alloc_failed', 'cublas_status_alloc_failed',
    )):
        return True
    return loading and any(code in message for code in (
        'cuda driver version is insufficient', 'cuda driver initialization failed',
        'no cuda-capable device is detected', 'cuda error: no kernel image is available',
    ))


def _verify(model_dir, expected):
    started = time.perf_counter()
    buffer = bytearray(1 << 23)
    view = memoryview(buffer)
    for name, digest in expected.items():
        hasher = hashlib.sha256()
        with (model_dir / name).open('rb', buffering=0) as stream:
            while size := stream.readinto(buffer):
                hasher.update(view[:size])
        if hasher.hexdigest() != digest:
            raise ValueError(f'The selected model does not match the quality profile: {name}')
    return time.perf_counter() - started


def _run_chunk(separator, chunk: Path, separated: Path, frames: int, sr: int):
    import numpy as np
    import soundfile as sf

    separated.unlink(missing_ok=True)
    if hasattr(separator, '_separate_file'):
        separator._separate_file(str(chunk), {'Vocals': 'vocals'})
    else:
        separator.separate(str(chunk), custom_output_names={'Vocals': 'vocals'})
    if not separated.is_file():
        raise RuntimeError('The separator did not produce the requested vocals WAV.')
    with sf.SoundFile(separated) as vocals:
        if vocals.samplerate != sr or vocals.channels != 2:
            raise RuntimeError('Separated vocals do not preserve the input format.')
        data = vocals.read(dtype='float32', always_2d=True)
    if len(data) > frames:
        data = data[:frames]
    elif len(data) < frames:
        pad = np.zeros((frames - len(data), 2), dtype=np.float32)
        data = np.vstack((data, pad))
    return data


def isolate(audio, folder, profile, model_dir, device, model_name):
    from inspect import signature
    import numpy as np
    import soundfile as sf
    import torch
    from audio_separator.separator import Separator
    timings = {'device_seconds': 0.0, 'setup_seconds': 0.0, 'load_seconds': 0.0}
    requested = device
    active = 'cpu'
    started = time.perf_counter()
    if requested in ('cuda', 'auto'):
        _report(0, 'Initializing CUDA')
    if requested in ('cuda', 'auto') and torch.cuda.is_available():
        try:
            torch.ones(1, device='cuda').item()
            active = 'cuda'
        except (RuntimeError, OSError):
            if requested == 'cuda':
                raise
    if requested == 'cuda' and active != 'cuda':
        raise RuntimeError('CUDA is unavailable for the selected separator.')
    timings['device_seconds'] = time.perf_counter() - started

    model_dir = Path(model_dir)
    model_dir.mkdir(parents=True, exist_ok=True)

    chunk_dir = folder / 'separation'
    chunk_dir.mkdir(parents=True, exist_ok=True)

    class InstalledSeparator(Separator):
        def check_ffmpeg_installed(self):
            subprocess.run([os.environ.get('FFMPEG') or 'ffmpeg', '-version'], check=True,
                           stdout=subprocess.DEVNULL)

        def download_model_files(self, filename):
            config = str((model_dir / filename).with_suffix('.yaml').absolute())
            self.model_friendly_name = 'BS-RoFormer'
            self.model_is_uvr_vip = False
            return filename, 'MDXC', 'BS-RoFormer', str(model_dir / filename), config

    def build_separator(target_device):
        started = time.perf_counter()
        sep = InstalledSeparator(
            log_level=logging.ERROR,
            model_file_dir=str(model_dir),
            output_dir=str(chunk_dir),
            output_format='WAV',
            normalization_threshold=0.9,
            amplification_threshold=0.0,
            output_single_stem='Vocals',
            sample_rate=44100,
            use_soundfile=True,
            **{precision_option: target_device == 'cuda'},
            mdxc_params={
                'segment_size': 256,
                'override_model_segment_size': True,
                'overlap': 4,
                'batch_size': 1,
                'pitch_shift': 0,
            },
        )
        sep.torch_device = torch.device(target_device)
        timings['setup_seconds'] += time.perf_counter() - started
        return sep

    def load_weights(sep):
        started = time.perf_counter()
        sep.load_model(model_filename=model_name)
        timings['load_seconds'] += time.perf_counter() - started

    precision_option = 'use_native_fp16' if 'use_native_fp16' in signature(Separator).parameters else 'use_autocast'
    _report(0, f'Preparing the separator on {active.upper()}')
    separator = build_separator(active)

    def switch_to_cpu():
        import gc

        nonlocal active, separator
        separator = None
        gc.collect()
        torch.cuda.empty_cache()
        active = 'cpu'
        separator = build_separator(active)
        load_weights(separator)

    try:
        _report(0, f'Loading BS-RoFormer weights on {active.upper()}')
        load_weights(separator)
    except (Exception, SystemExit) as error:
        if requested != 'auto' or active != 'cuda' or not _cuda_fallback(error, loading=True):
            raise
        separator = None
    if separator is None:
        _report(0, 'Loading BS-RoFormer weights on CPU')
        switch_to_cpu()

    from importlib.metadata import PackageNotFoundError, version
    try:
        known_version = version('audio-separator') == '0.47.0'
    except PackageNotFoundError:
        known_version = False
    architecture = type(separator.model_instance).__module__
    bs_windows = (known_version
                  and architecture == 'audio_separator.separator.architectures.mdxc_separator'
                  and getattr(separator.model_instance, 'roformer_model_type', None) == 'bs_roformer')
    if bs_windows:
        transform = separator.model_instance.model_run.stft_kwargs
        fft, hop = transform['n_fft'], transform['hop_length']
        bs_segment = hop * (separator.model_instance.segment_size - 1)
    chunk_file = chunk_dir / 'input.flac'
    separated = chunk_dir / 'vocals.wav'

    def prepare_chunk(start, frames):
        padded = (fft // 2 // hop + 1) * hop if bs_windows and 0 < frames <= fft // 2 else frames
        if start == 0 and frames == total_frames and padded == frames and source.subtype == 'PCM_24':
            return audio
        source.seek(start)
        with sf.SoundFile(chunk_file, 'w', samplerate=sr, channels=source.channels, subtype='PCM_24') as staged:
            for samples in source.blocks(blocksize=65536, frames=frames, dtype='float32', always_2d=True):
                staged.write(samples)
            if staged.frames != frames:
                raise RuntimeError('The input audio ended before the requested block.')
            if padded > frames:
                staged.write(np.zeros((padded - frames, source.channels), dtype='float32'))
        return chunk_file

    def process_chunk(start, frames, end):
        chunk = prepare_chunk(start, frames)
        model_frames = (end - start) * 98 // 100

        def windows(done, count):
            position = start + model_frames * done // count
            _report(1000 * position // max(total_frames, 1), f'Separating vocals on {active.upper()} (window {done}/{count})')

        def run_model():
            inverse = (_roformer_inverse_length(torch, frames, fft, hop)
                       if bs_windows and fft // 2 < frames < bs_segment and frames % hop else nullcontext())
            with _model_windows(separator, windows), inverse:
                return _run_chunk(separator, chunk, separated, frames, sr)

        _report(1000 * start // max(total_frames, 1), f'Separating vocals on {active.upper()}')
        try:
            out = run_model()
        except (Exception, SystemExit) as error:
            if requested != 'auto' or active != 'cuda' or not _cuda_fallback(error):
                raise
        else:
            return out
        _report(1000 * start // max(total_frames, 1), 'Retrying separation on CPU')
        switch_to_cpu()
        return run_model()

    reloads = timings['setup_seconds'] + timings['load_seconds']
    inference = time.perf_counter()
    result = folder / 'vocals.flac'
    with sf.SoundFile(audio) as source, sf.SoundFile(result, 'w', samplerate=44100, channels=2, subtype='PCM_24') as target:
        sr = source.samplerate
        total_frames = source.frames
        if total_frames <= 0:
            raise ValueError('The selected audio stream contains no samples.')
        audio_seconds = total_frames / sr
        chunk_frames = CHUNK_SECONDS * sr
        overlap_frames = OVERLAP_SECONDS * sr
        guard_frames = GUARD_SECONDS * sr
        blend_frames = overlap_frames - 2 * guard_frames
        step_frames = chunk_frames - overlap_frames

        if total_frames <= chunk_frames or blend_frames <= 0:
            out = process_chunk(0, total_frames, total_frames)
            _report(980, 'Writing separated vocals')
            target.write(out)
            chunk_file.unlink(missing_ok=True)
            separated.unlink(missing_ok=True)
        else:
            alpha = (0.5 - 0.5 * np.cos(np.pi * np.linspace(0.0, 1.0, blend_frames, dtype=np.float32)))[:, None]
            pending_tail = None
            cursor = 0
            while cursor < total_frames:
                n_frames = min(chunk_frames, total_frames - cursor)
                if total_frames - (cursor + n_frames) < overlap_frames + sr:
                    n_frames = total_frames - cursor
                is_last = (cursor + n_frames) >= total_frames
                start = cursor
                end = total_frames if is_last else cursor + n_frames - overlap_frames
                out = process_chunk(start, n_frames, end)
                chunk_file.unlink(missing_ok=True)
                separated.unlink(missing_ok=True)

                mixed_start = start + (end - start) * 98 // 100
                _report(1000 * mixed_start // total_frames, 'Mixing separated vocals' if pending_tail is not None else 'Writing separated vocals')
                if pending_tail is None:
                    if is_last:
                        target.write(out)
                    else:
                        target.write(out[:-overlap_frames])
                        pending_tail = out[-overlap_frames:].copy()
                else:
                    target.write(pending_tail[:guard_frames])
                    prev_mid = pending_tail[guard_frames:guard_frames + blend_frames]
                    curr_mid = out[guard_frames:guard_frames + blend_frames]
                    target.write((1.0 - alpha) * prev_mid + alpha * curr_mid)
                    del prev_mid, curr_mid
                    target.write(out[guard_frames + blend_frames:overlap_frames])
                    if is_last:
                        target.write(out[overlap_frames:])
                        pending_tail = None
                    else:
                        target.write(out[overlap_frames:-overlap_frames])
                        pending_tail = out[-overlap_frames:].copy()
                del out
                if is_last:
                    break
                cursor += step_frames

    reloads = timings['setup_seconds'] + timings['load_seconds'] - reloads
    _report(1000, 'Separated audio written')
    return result, {
        'profile': profile,
        'model': model_name,
        'device': active,
        'audio_seconds': audio_seconds,
        **timings,
        'inference_seconds': time.perf_counter() - inference - reloads,
    }


def native_path(value):
    path = os.path.abspath(value)
    if sys.platform != 'win32' or len(path) < 150:
        return path
    import _winapi

    prefix = '\\\\?\\'
    if path.startswith(prefix):
        extended = path
    elif path.startswith('\\\\'):
        extended = prefix + 'UNC\\' + path[2:]
    else:
        extended = prefix + path
    try:
        short = _winapi.GetShortPathName(extended)
    except (AttributeError, OSError):
        return extended
    return short if short.startswith(prefix) else extended


def short_directory(parent, cleanup, handles, allowed):
    import _winapi
    import msvcrt
    import tempfile

    parent = Path(parent)
    for old in parent.glob('hp-????????'):
        marker = old / ('hephaestus-' + old.name + '.lock')
        if old.is_symlink() or old.is_junction() or not old.is_dir():
            continue
        try:
            if marker.is_symlink() or marker.is_junction() or marker.stat().st_size:
                continue
            claim = _winapi.CreateFile(str(marker), _winapi.GENERIC_READ, 0, 0, _winapi.OPEN_EXISTING, 0, 0)
            try:
                files = [path for path in old.iterdir() if path != marker]
                if any(path.name not in allowed or path.is_symlink() or path.is_junction() or not path.is_file() for path in files):
                    continue
                for path in files:
                    path.unlink(missing_ok=True)
            finally:
                _winapi.CloseHandle(claim)
            marker.unlink(missing_ok=True)
            old.rmdir()
        except OSError:
            continue
    path = Path(cleanup.enter_context(tempfile.TemporaryDirectory(prefix='hp-', dir=parent, ignore_cleanup_errors=True)))
    marker = cleanup.enter_context((path / ('hephaestus-' + path.name + '.lock')).open('xb'))
    handle = msvcrt.get_osfhandle(marker.fileno())
    os.set_handle_inheritable(handle, True)
    handles.append(handle)
    return path


def run_with_short_image(runtime, arguments, accelerator):
    from contextlib import ExitStack
    import shutil
    import tempfile

    base = Path(native_path(sys.base_prefix))
    version = f'python{sys.version_info.major}{sys.version_info.minor}'
    names = ('python.exe', 'python3.dll', version + '.dll', 'vcruntime140.dll', 'vcruntime140_1.dll',
             'msvcp140.dll', 'msvcp140_1.dll', 'vcomp140.dll')
    libraries = ('onnxruntime.dll', 'onnxruntime_providers_shared.dll', 'onnxruntime_providers_cuda.dll',
                 'onnxruntime_pybind11_state.pyd')
    allowed = set(names + libraries + (version + '._pth',))
    handles = []
    with ExitStack() as cleanup:
        directory = short_directory(tempfile.gettempdir(), cleanup, handles, allowed)
        for name in names:
            source = base / name
            if source.is_file():
                target = Path(directory) / name
                try:
                    os.link(source, target)
                except OSError:
                    shutil.copyfile(source, target)
        python = native_path(Path(directory) / 'python.exe')
        if len(python) >= 240:
            raise OSError('The Windows temporary directory path is too long for vocal separation.')
        (Path(directory) / (version + '._pth')).write_text('\n'.join(sys.path) + '\n', encoding='utf-8')
        binding = []
        if accelerator:
            capi = Path(native_path(accelerator / 'onnxruntime/capi'))
            try:
                links = Path(directory)
                extension = links / 'onnxruntime_pybind11_state.pyd'
                if len(str(extension.absolute())) >= 260:
                    raise OSError('The ONNX Runtime extension path is too long.')
                for name in libraries:
                    try:
                        os.link(capi / name, links / name)
                    except OSError:
                        shutil.copyfile(capi / name, links / name)
                binding.append(extension)
            except OSError as error:
                if arguments[-1] == 'cuda':
                    raise OSError('Install Hephaestus in a shorter folder to use CUDA for vocal separation.') from error
                arguments = (*arguments[:-1], 'cpu')
        command = [python, '-I', '-B', '-X', 'utf8', os.path.abspath(__file__), *arguments, runtime, *binding]
        startup = subprocess.STARTUPINFO(lpAttributeList={'handle_list': handles})
        return subprocess.call(command, stdout=sys.stdout, stderr=sys.stderr, startupinfo=startup,
                               creationflags=subprocess.CREATE_NO_WINDOW)


def run(audio, folder, profile, models, device, runtime_dir=None, short_binding=None):
    if profile not in MODELS:
        raise ValueError(f'Unsupported separation profile: {profile}')
    runtime = Path(runtime_dir) if runtime_dir else Path(sys.executable).parent
    if runtime.name.lower() == 'scripts':
        runtime = runtime.parent
    accelerator = runtime.parent / 'accelerator'
    use_accelerator = device in ('auto', 'cuda') and Path(native_path(accelerator / 'torch/lib/torch_cuda.dll')).is_file()
    if sys.platform == 'win32':
        sys.path[:] = [native_path(entry) if os.path.isabs(entry) else entry for entry in sys.path]
        binding = Path(native_path(accelerator)) / 'onnxruntime/capi/onnxruntime_pybind11_state.pyd'
        long_accelerator = use_accelerator and len(str(binding)) >= 260
        if runtime_dir is None and (long_accelerator or len(os.path.abspath(sys.executable)) >= 239):
            arguments = (audio, folder, profile, models, device)
            raise SystemExit(run_with_short_image(runtime, arguments, accelerator if long_accelerator else None))

    import json
    from concurrent.futures import ThreadPoolExecutor

    model_dir = Path(native_path(models))
    model_name = next((name for name in MODELS[profile] if (model_dir / name).is_file()), MODELS[profile][0])
    expected = {model_name: '5b84f37e8d444c8cb30c79d77f613a41c05868ff9c9ac6c7049c00aefae115aa',
                Path(model_name).with_suffix('.yaml').name: '2bfdd16c656bd9519aba757cc4f8834b7ede675eb1e00ec4772d74ae1c41af7f'}
    with ThreadPoolExecutor(1) as pool:
        checksum = pool.submit(_verify, model_dir, expected)
        _report(0, 'Importing separation libraries')
        started = time.perf_counter()
        if use_accelerator:
            sys.path.insert(0, native_path(accelerator))
            if short_binding:
                import importlib.util
                import torch
                name = 'onnxruntime.capi.onnxruntime_pybind11_state'
                spec = importlib.util.spec_from_file_location(name, short_binding)
                module = importlib.util.module_from_spec(spec)
                spec.loader.exec_module(module)
                sys.modules[name] = module
        import numpy
        import soundfile
        import torch
        import audio_separator.separator.architectures.mdxc_separator
        import_seconds = time.perf_counter() - started
        _report(0, 'Verifying model checksum')
        checksum_seconds = checksum.result()
    if audio == '--check':
        cuda = use_accelerator and torch.cuda.is_available()
        if device == 'cuda' and not cuda:
            raise RuntimeError('CUDA is unavailable for the selected separator.')
        print(f"BS-RoFormer ({'CUDA' if cuda else 'CPU'})")
        return
    output = Path(native_path(folder))
    _, details = isolate(Path(native_path(audio)), output, profile, model_dir, device, model_name)
    details.update(import_seconds=import_seconds, checksum_seconds=checksum_seconds)
    (output / 'separation.json').write_text(json.dumps(details), encoding='utf-8')


if __name__ == '__main__':
    run(*sys.argv[1:])
