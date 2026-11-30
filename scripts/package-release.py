#!/usr/bin/env python3
"""Build complete portable packages; macOS signing is a separate mandatory release step."""
import os
from pathlib import Path
import platform
import plistlib
import shutil
import subprocess
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
os.chdir(ROOT)
version = tomllib.loads((ROOT / 'Cargo.toml').read_text())['package']['version']
system = platform.system()
arch = {'aarch64': 'arm64', 'AMD64': 'x86_64', 'arm64': 'arm64'}.get(platform.machine(), platform.machine())
name = f'Rustable-{system.lower()}-{arch}'
packages = ROOT / 'target' / 'packages'
packages.mkdir(parents=True, exist_ok=True)
staging = tempfile.TemporaryDirectory(prefix='.package-', dir=packages)
stage = Path(staging.name) / name
stage.mkdir()
dist = ROOT / 'dist'
dist.mkdir(exist_ok=True)
def run(*args):
    subprocess.run(args, check=True)
def install_stage():
    # Replace the complete generated package: merging can retain obsolete JDBC
    # drivers/native libraries, or a previous app's invalid code signature.
    destination = packages / name
    # Keep the backup outside automatic temporary cleanup. Even a failed rollback
    # (for example a locked Windows directory) must leave it recoverable.
    previous = packages / f'.{name}.previous-{os.getpid()}'
    if previous.exists():
        raise SystemExit(f'Inspect the previous package backup before retrying: {previous}')
    if destination.exists():
        destination.rename(previous)
    try:
        stage.rename(destination)
    except OSError:
        if previous.exists():
            previous.rename(destination)
        raise
    if previous.exists():
        shutil.rmtree(previous)
    return destination
helper = ['mise', 'exec', '--', 'cargo', 'run', '--locked', '--manifest-path', 'tools/package/Cargo.toml', '--']
try:
    run('mise', 'run', 'build-jdbc')
    run(*helper, 'validate-lsps')
    if system == 'Darwin':
        app = stage / 'Rustable.app'
        run(*helper, 'bundle', os.environ.get('RUSTABLE_RELEASE_BINARY', 'target/release/rustable'), str(app))
        path = app / 'Contents/Info.plist'
        with path.open('rb') as f:
            info = plistlib.load(f)
        info['CFBundleShortVersionString'] = version
        info['CFBundleVersion'] = version
        info['CFBundleIconFile'] = 'Rustable.icns'
        shutil.copy2(ROOT / 'assets/Rustable.icns', app / 'Contents/Resources/Rustable.icns')
        with path.open('wb') as f:
            plistlib.dump(info, f)
        # Signed/notarized distribution archives are created only after signing.
        print(install_stage() / 'Rustable.app')
    else:
        run(*helper, 'licenses')
        suffix = '.exe' if system == 'Windows' else ''
        for source in [ROOT / f'target/release/rustable{suffix}', ROOT / f'target/lsp-tools/bin/syntaqlite{suffix}', ROOT / f'target/pg-language-server/release/rustable-postgres-language-server{suffix}']:
            if not source.is_file():
                raise SystemExit(f'Missing required executable: {source}')
            shutil.copy2(source, stage / source.name)
        shutil.copytree(ROOT / 'target/bundle-licenses', stage / 'Licenses')
        shutil.copytree(ROOT / 'target/jdbc', stage / 'jdbc')
        shutil.copy2(ROOT / 'LICENSE', stage / 'LICENSE')
        if system == 'Windows':
            # Dependency/license archives can preserve Unix-epoch timestamps. ZIP's
            # date range starts in 1980; clamp metadata without changing file bytes.
            artifact = Path(staging.name) / f'{name}.zip'
            with zipfile.ZipFile(artifact, 'w', zipfile.ZIP_DEFLATED, strict_timestamps=False) as archive:
                for path in sorted(stage.rglob('*')):
                    archive.write(path, path.relative_to(stage.parent))
        else:
            artifact = Path(shutil.make_archive(str(Path(staging.name) / name), 'gztar', stage.parent, stage.name))
        install_stage()
        os.replace(artifact, dist / artifact.name)
finally:
    staging.cleanup()
