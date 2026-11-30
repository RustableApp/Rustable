#!/usr/bin/env python3
"""Check atomic JDBC runtime replacement without building Java or Rust."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('build_jdbc', Path(__file__).with_name('build-jdbc.py'))
builder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(builder)


class RuntimeInstallationTests(unittest.TestCase):
    def test_success_replaces_old_runtime_and_removes_backup(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            old, stage = root / 'jdbc', root / 'staged'
            old.mkdir()
            stage.mkdir()
            (old / 'old.jar').write_bytes(b'old')
            (stage / 'new.jar').write_bytes(b'new')
            builder.install_runtime(stage, old)
            self.assertEqual((old / 'new.jar').read_bytes(), b'new')
            self.assertFalse((old / 'old.jar').exists())
            self.assertFalse(stage.exists())
            self.assertEqual(list(root.iterdir()), [old])

    def replacement_failure(self, rollback_failure):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            destination = root / 'jdbc'
            destination.mkdir()
            (destination / 'old.jar').write_bytes(b'irreplaceable old runtime')
            backup = root / f'.jdbc.previous-{os.getpid()}'
            original_rename = Path.rename
            with tempfile.TemporaryDirectory(dir=root, prefix='jdbc-build-') as staging:
                stage = Path(staging) / 'jdbc'
                stage.mkdir()
                (stage / 'new.jar').write_bytes(b'new')

                def rename(path, target):
                    if path == stage:
                        raise OSError('injected install failure')
                    if rollback_failure and path == backup:
                        raise OSError('injected rollback failure')
                    return original_rename(path, target)

                with patch.object(Path, 'rename', rename):
                    with self.assertRaisesRegex(OSError, 'rollback' if rollback_failure else 'install'):
                        builder.install_runtime(stage, destination)
            # The builder's temporary stage is now gone, just as in main().
            self.assertFalse(Path(staging).exists())
            survivor = backup if rollback_failure else destination
            self.assertEqual((survivor / 'old.jar').read_bytes(), b'irreplaceable old runtime')
            self.assertFalse((survivor / 'new.jar').exists())
            if rollback_failure:
                self.assertFalse(destination.exists())
                retry = root / 'retry'
                retry.mkdir()
                with self.assertRaisesRegex(RuntimeError, 'Inspect the previous'):
                    builder.install_runtime(retry, destination)
                self.assertTrue((backup / 'old.jar').exists())
            else:
                self.assertFalse(backup.exists())

    def test_failed_replacement_restores_previous_runtime(self):
        self.replacement_failure(False)

    def test_failed_rollback_backup_survives_temporary_cleanup_and_retry(self):
        self.replacement_failure(True)

    def test_maven_resolution_uses_windows_command_script(self):
        for platform, command in [('nt', 'mvn.cmd'), ('posix', 'mvn')]:
            with patch.object(builder.shutil, 'which', return_value=f'/mise/bin/{command}') as which:
                self.assertEqual(builder.maven_command(platform), f'/mise/bin/{command}')
                which.assert_called_once_with(command)
        with patch.object(builder.shutil, 'which', return_value=None):
            with self.assertRaisesRegex(SystemExit, 'pinned Maven'):
                builder.maven_command('nt')


if __name__ == '__main__':
    unittest.main()
