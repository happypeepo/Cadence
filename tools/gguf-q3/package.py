"""Assemble portable builds with pinned desktop binaries and Nano Q3 GGUF."""
import argparse
from pathlib import Path
import hashlib
import shutil
import tarfile
import tempfile
import tomllib
import zipfile

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[1] / 'target/gguf-q3/public'
DEFAULT_ONNX = HERE.parents[1] / 'desktop/assets/hey_cadence.onnx'
MODEL = tomllib.loads((HERE/'q3.toml').read_text())['nano-q3-gguf']
NAME, SHA = next(iter(MODEL['files'].items()))


def digest(p):
    with p.open('rb') as handle:
        return hashlib.file_digest(handle, 'sha256').hexdigest()


def require(p, sha):
    if digest(p) != sha:
        raise ValueError(f"Wrong input digest for {p}")


def normalize_version(raw: str) -> str:
    version = raw.strip().removeprefix('v')
    if not version or any(ch in version for ch in ('/', '\\', '..')):
        raise ValueError(f"Invalid version string: {raw!r}")
    return version


def package(
    work,
    desktop,
    windows,
    *,
    version='0.3.0',
    expected_sha=None,
    allow_unpinned=False,
    out=OUT,
    onnx=DEFAULT_ONNX,
):
    version = normalize_version(version)
    if expected_sha is not None:
        require(desktop, expected_sha)
    elif not allow_unpinned:
        kind = 'Windows' if windows else 'Linux'
        raise ValueError(f"Missing pinned SHA-256 for {kind} desktop binary (or pass --allow-unpinned)")
    if windows:
        suffix, platform, target = '.exe', 'Windows', 'x86_64-pc-windows-gnu'
        launch = 'Start Cadence Q3.cmd'
        script = '@echo off\nsetlocal\nset "APPDATA=%~dp0profile"\nstart "" "%~dp0bin\\cadence-desktop.exe"\n'
    else:
        suffix, platform, target = '', 'Linux', 'x86_64-unknown-linux-gnu'
        launch = 'start-cadence-q3.sh'
        script = '#!/bin/sh\nset -eu\nbase=$(CDPATH= cd -P "$(dirname "$0")" && pwd)\nexport XDG_CONFIG_HOME="$base/profile"\nexec "$base/bin/cadence-desktop"\n'
    host = work/'rust'/target/'release'/('cadence-gguf-host'+suffix)
    if host.read_bytes()[:2] != desktop.read_bytes()[:2]:
        raise ValueError('Wrong helper platform')
    name = f'Cadence-{version}-Q3-{platform}-x64'
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)/name
        binaries = folder/'bin'
        binaries.mkdir(parents=True)
        for src in (desktop, host):
            dest = binaries/src.name
            shutil.copyfile(src, dest)
            dest.chmod(0o755)
        if onnx is not None and Path(onnx).is_file():
            shutil.copyfile(onnx, binaries/Path(onnx).name)
        shutil.copyfile(HERE/'q3.toml', binaries/'models.toml')
        model_dir = folder/'profile/dev.cadence.desktop'/MODEL['model']
        model_dir.mkdir(parents=True)
        shutil.copyfile(out/NAME, model_dir/NAME)
        (folder/launch).write_text(script, newline='\r\n' if windows else '\n')
        (folder/launch).chmod(0o755)
        (folder/'README.txt').write_text(f"""Cadence Q3 · {platform} x64 · portable preview

Extract the entire archive to a writable local folder. Quit any running Cadence
instance. Run {launch} from this folder. On Linux use ./start-cadence-q3.sh.
Do not start the executable inside bin directly.

This build uses the v{version} desktop and a custom CPU helper for Nano Q3_K_M.
Use Copy to move text into other apps. The model is included. Ignore the
standard desktop's 335 MB download/repair label, which describes Q4. If the
model is damaged, extract a fresh copy of this archive. The Q3 file is
228,251,072 bytes. Repair uses the Q3 file on GitHub.

Use a private local folder. Settings and any history you enable live inside
profile. Never share a used profile. Leave launch at login off because it
bypasses the portable launcher. The normal app and this build share the
single-instance endpoint. This preview is unsigned.

Model derived from CohereLabs/cohere-transcribe-2.0-nano, revision
bb5db01cc62986c11ea68c7e141ca95a262cc35b, converted to mixed Q3_K GGUF
with the timestamp heads removed for text-only dictation.
The tokenizer and front end come from the pinned Handy GGUF. See licenses.
""")
        licenses = folder/'licenses'
        licenses.mkdir()
        for src, dest in [(HERE.parents[1]/'LICENSE','Cadence.txt'),
                          (HERE.parents[1]/'desktop/fonts/OFL.txt','fonts-OFL.txt'),
                          (work/'transcribe/LICENSE','transcribe.txt'),
                          (work/'transcribe/ggml/LICENSE','ggml.txt'),
                          (work/'transcribe/THIRD-PARTY-LICENSES.md','third-party.md'),
                          (work/'Apache-2.0.txt','model-Apache-2.0.txt')]:
            shutil.copyfile(src,licenses/dest)
        if windows:
            shutil.copyfile('/opt/homebrew/opt/mingw-w64/COPYING',licenses/'mingw.txt')
        else:
            for lib in ('libcxx','libcxxabi'):
                src=next(work.glob(f'tools/lib/python*/site-packages/ziglang/lib/{lib}/LICENSE.TXT'))
                shutil.copyfile(src,licenses/(lib+'.txt'))
        files = sorted(p for p in folder.rglob('*') if p.is_file())
        (folder/'SHA256SUMS').write_text(''.join(f'{digest(p)}  {p.relative_to(folder)}\n' for p in files))
        archive=out/(name+('.zip' if windows else '.tar.gz'))
        if windows:
            with zipfile.ZipFile(archive,'w',compression=zipfile.ZIP_DEFLATED,compresslevel=1) as z:
                for p in files+[folder/'SHA256SUMS']:
                    z.write(p,p.relative_to(tmp))
        else:
            with tarfile.open(archive,'w:gz',compresslevel=1) as tar:
                tar.add(folder,arcname=name)
        return archive


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description='Assemble portable Cadence Nano Q3 GGUF builds.')
    parser.add_argument('work', type=Path, help='Temporary build work directory')
    parser.add_argument('win', type=Path, help='Windows cadence-desktop.exe path')
    parser.add_argument('linux', type=Path, help='Linux cadence-desktop path')
    parser.add_argument('--version', default='0.3.0', help='Desktop release version (e.g. 0.3.1)')
    parser.add_argument('--win-sha', default=None, help='Expected SHA-256 hex digest for Windows desktop binary')
    parser.add_argument('--linux-sha', default=None, help='Expected SHA-256 hex digest for Linux desktop binary')
    parser.add_argument('--allow-unpinned', action='store_true', help='Skip required digest checks for local test runs')
    parser.add_argument('--out', type=Path, default=OUT, help='Output directory containing the Q3 model file')
    parser.add_argument('--onnx', type=Path, default=DEFAULT_ONNX, help='Optional hey_cadence.onnx wake-word asset path')
    return parser.parse_args(argv)


if __name__ == '__main__':
    args = parse_args()
    version = normalize_version(args.version)
    if not args.allow_unpinned:
        if not args.win_sha or not args.linux_sha:
            raise SystemExit('error: --win-sha and --linux-sha are required unless --allow-unpinned is set')
        require(args.out/NAME, SHA)
    elif not (args.out/NAME).is_file():
        raise FileNotFoundError(f'Missing Q3 model file: {args.out/NAME}')
    paths = [
        args.out/NAME,
        package(
            args.work,
            args.win,
            True,
            version=version,
            expected_sha=args.win_sha,
            allow_unpinned=args.allow_unpinned,
            out=args.out,
            onnx=args.onnx,
        ),
        package(
            args.work,
            args.linux,
            False,
            version=version,
            expected_sha=args.linux_sha,
            allow_unpinned=args.allow_unpinned,
            out=args.out,
            onnx=args.onnx,
        ),
    ]
    manifest = args.out/f'Cadence-{version}-Q3.sha256'
    manifest.write_text(''.join(f'{digest(p)}  {p.name}\n' for p in paths))
