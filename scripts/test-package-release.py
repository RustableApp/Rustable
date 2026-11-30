#!/usr/bin/env python3
"""Exercise package replacement and archives without compiling or signing code."""
import contextlib
import io
import os
from pathlib import Path
import plistlib
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile

SCRIPT = Path(__file__).with_name('package-release.py')


class PackageReleaseTests(unittest.TestCase):
    def package(self, system, fail=False, rollback_failure=False, stale_lsp=False):
        temporary = tempfile.TemporaryDirectory(prefix='rustable-package-test-')
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        (root / 'scripts').mkdir()
        shutil.copy2(SCRIPT, root / 'scripts/package-release.py')
        (root / 'Cargo.toml').write_text('[package]\nversion="1.2.3"\n')
        suffix = '.exe' if system == 'Windows' else ''
        for relative in [f'target/release/rustable{suffix}',
                         f'target/lsp-tools/bin/syntaqlite{suffix}',
                         f'target/pg-language-server/release/rustable-postgres-language-server{suffix}',
                         'target/bundle-licenses/NOTICE', 'target/jdbc/runtime/bin/java',
                         'target/jdbc/drivers/current.jar', 'assets/Rustable.icns', 'LICENSE']:
            path = root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'fixture')
        name = f'Rustable-{system.lower()}-x86_64'
        destination = root / 'target/packages' / name
        destination.mkdir(parents=True)
        (destination / 'obsolete.jar').write_text('preserve until successful replacement')
        (root / 'dist').mkdir()
        artifact = root / 'dist' / (name + ('.zip' if system == 'Windows' else '.tar.gz'))
        artifact.write_bytes(b'previous archive')
        if fail:
            (root / f'target/release/rustable{suffix}').unlink()

        commands = []
        def run(args, **kwargs):
            commands.append(args)
            if args[-1] == 'validate-lsps' and stale_lsp:
                raise subprocess.CalledProcessError(1, args)
            if len(args) >= 3 and args[-3] == 'bundle':
                app = Path(args[-1])
                (app / 'Contents/Resources').mkdir(parents=True)
                with (app / 'Contents/Info.plist').open('wb') as stream:
                    plistlib.dump({}, stream)
            return None

        original_rename = Path.rename
        def rename(path, target):
            if rollback_failure and (
                path.parent.name.startswith('.package-') or '.previous-' in path.name
            ):
                raise OSError('Injected directory lock')
            return original_rename(path, target)

        previous_cwd = Path.cwd()
        try:
            with patch('platform.system', return_value=system), \
                 patch('platform.machine', return_value='AMD64'), \
                 patch('subprocess.run', side_effect=run), \
                 patch('pathlib.Path.rename', new=rename), \
                 contextlib.redirect_stdout(io.StringIO()):
                if stale_lsp:
                    with self.assertRaises(subprocess.CalledProcessError):
                        runpy.run_path(str(root / 'scripts/package-release.py'), run_name='__main__')
                elif rollback_failure:
                    with self.assertRaises(OSError):
                        runpy.run_path(str(root / 'scripts/package-release.py'), run_name='__main__')
                elif fail:
                    with self.assertRaises(SystemExit):
                        runpy.run_path(str(root / 'scripts/package-release.py'), run_name='__main__')
                else:
                    runpy.run_path(str(root / 'scripts/package-release.py'), run_name='__main__')
        finally:
            os.chdir(previous_cwd)
        self.assertEqual(tuple(commands[0]), ('mise', 'run', 'build-jdbc'))
        self.assertEqual(commands[1][-1], 'validate-lsps')
        if stale_lsp:
            self.assertEqual(len(commands), 2, 'Invalid language helpers must stop before staging or licenses')
        return destination, artifact

    def test_stale_language_helper_preserves_previous_portable_package(self):
        for system in ['Linux', 'Windows']:
            with self.subTest(system=system):
                destination, artifact = self.package(system, stale_lsp=True)
                self.assertEqual((destination / 'obsolete.jar').read_text(), 'preserve until successful replacement')
                self.assertEqual(artifact.read_bytes(), b'previous archive')

    def test_portable_packages_replace_stale_files_and_preserve_archive_layout(self):
        for system in ['Linux', 'Windows']:
            with self.subTest(system=system):
                destination, artifact = self.package(system)
                self.assertFalse((destination / 'obsolete.jar').exists())
                self.assertTrue((destination / 'jdbc/drivers/current.jar').is_file())
                if system == 'Windows':
                    with zipfile.ZipFile(artifact) as archive:
                        members = archive.namelist()
                else:
                    with tarfile.open(artifact) as archive:
                        members = archive.getnames()
                self.assertIn(destination.name + '/jdbc/drivers/current.jar', members)
                self.assertNotIn(destination.name + '/obsolete.jar', members)

    def test_missing_input_preserves_previous_package_and_archive(self):
        destination, artifact = self.package('Linux', fail=True)
        self.assertTrue((destination / 'obsolete.jar').is_file())
        self.assertEqual(artifact.read_bytes(), b'previous archive')

    def test_failed_rollback_retains_recoverable_previous_package(self):
        destination, artifact = self.package('Linux', rollback_failure=True)
        backups = list(destination.parent.glob(f'.{destination.name}.previous-*'))
        self.assertEqual(len(backups), 1)
        self.assertTrue((backups[0] / 'obsolete.jar').is_file())
        self.assertEqual(artifact.read_bytes(), b'previous archive')

    def test_macos_replaces_old_bundle_and_sets_version(self):
        destination, _ = self.package('Darwin')
        self.assertFalse((destination / 'obsolete.jar').exists())
        with (destination / 'Rustable.app/Contents/Info.plist').open('rb') as stream:
            self.assertEqual(plistlib.load(stream)['CFBundleVersion'], '1.2.3')


if __name__ == '__main__':
    unittest.main()
