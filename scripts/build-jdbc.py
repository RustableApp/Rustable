#!/usr/bin/env python3
"""Build the JDBC bridge and a private runtime using the project's mise JDK."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / 'target/jdbc'


def install_runtime(stage, destination):
    """Keep the previous runtime recoverable even if installation/rollback fails."""
    previous = destination.with_name(f'.{destination.name}.previous-{os.getpid()}')
    if previous.exists():
        raise RuntimeError(f'Inspect the previous JDBC runtime backup before retrying: {previous}')
    replacing = destination.exists()
    if replacing:
        destination.rename(previous)
    try:
        stage.rename(destination)
    except OSError:
        if replacing:
            previous.rename(destination)
        raise
    if replacing:
        shutil.rmtree(previous)


def maven_command(platform_name):
    command = shutil.which('mvn.cmd' if platform_name == 'nt' else 'mvn')
    if command is None:
        raise SystemExit('Run mise run build-jdbc with the pinned Maven tool installed.')
    return command


def main():
    # mise supplies JAVA_HOME; never fall through to the macOS installer stub.
    java_home = Path(os.environ.get('JAVA_HOME', ''))
    suffix = '.exe' if os.name == 'nt' else ''
    jlink = java_home / f'bin/jlink{suffix}'
    if not java_home.is_absolute() or not jlink.is_file():
        raise SystemExit('Run mise run build-jdbc with the pinned Java tool installed.')
    maven = maven_command(os.name)
    subprocess.run([maven, '-f', str(ROOT / 'tools/jdbc/pom.xml'), '-Pdrivers', 'package'], check=True)
    OUTPUT.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='jdbc-build-', dir=OUTPUT.parent) as directory:
        stage = Path(directory) / 'jdbc'
        stage.mkdir()
        # DM8 initializes EUC-KR even for UTF-8 sessions. jdeps cannot infer this provider.
        subprocess.run([str(jlink), '--add-modules',
                        'java.se,jdk.charsets,jdk.crypto.ec,jdk.unsupported,jdk.security.auth,jdk.naming.dns,jdk.zipfs,jdk.net,jdk.security.jgss',
                        '--strip-debug', '--no-header-files', '--no-man-pages',
                        '--output', str(stage / 'runtime')], check=True)
        built = ROOT / 'tools/jdbc/target'
        shutil.copy2(built / 'rustable-jdbc.jar', stage)
        shutil.copytree(built / 'drivers', stage / 'drivers')
        notices = stage / 'licenses'
        shutil.copytree(ROOT / 'tools/jdbc/licenses', notices)
        for name, jar in [('Oracle', stage / 'drivers/oracle.jar'),
                          ('Dameng', stage / 'drivers/dameng.jar'), ('Bridge', stage / 'rustable-jdbc.jar')]:
            with zipfile.ZipFile(jar) as archive:
                for entry in archive.namelist():
                    leaf = Path(entry).name
                    if leaf.upper().startswith(('LICENSE', 'NOTICE', 'COPYRIGHT')) and not entry.endswith('/'):
                        target = notices / name / entry
                        target.parent.mkdir(parents=True, exist_ok=True)
                        target.write_bytes(archive.read(entry))
        # jlink preserves the runtime module legal notices under runtime/legal.
        shutil.copy2(java_home / 'release', notices / 'Java-release.txt')
        subprocess.run([str(stage / f'runtime/bin/java{suffix}'), '--version'], check=True)
        install_runtime(stage, OUTPUT)
    print(f'JDBC bridge, drivers, private Java runtime and notices: {OUTPUT}')


if __name__ == '__main__':
    main()
