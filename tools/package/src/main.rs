//! Cargo-only packaging helper. Never runs the application or accesses databases.
mod updates;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SQLITE_VERSION: &str = "0.13.3";
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}
fn require(path: &Path, reason: &str) -> Result<()> {
    if !path.is_file() {
        return Err(format!("Missing {}: {reason}", path.display()).into());
    }
    Ok(())
}
fn run(command: &mut Command) -> Result<()> {
    let status = command.status()?;
    if !status.success() {
        return Err(format!("Command failed ({status}): {command:?}").into());
    }
    Ok(())
}
fn version_matches(binary: &Path, version: &str) -> bool {
    Command::new(binary)
        .arg("--version")
        .output()
        .is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .any(|word| word == version)
        })
}
fn server_source_fingerprint(root: &Path, compiler: &[u8]) -> Result<String> {
    fn hash_tree(path: &Path, hash: &mut std::collections::hash_map::DefaultHasher) -> Result<()> {
        let mut paths = fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.sort();
        for path in paths {
            path.file_name().hash(hash);
            if path.is_dir() {
                hash_tree(&path, hash)?;
            } else {
                fs::read(&path)?.hash(hash);
            }
        }
        Ok(())
    }
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    compiler.hash(&mut hash);
    for name in [
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_BUILD_TARGET",
        "MACOSX_DEPLOYMENT_TARGET",
    ] {
        env::var_os(name).hash(&mut hash);
    }
    for name in [
        "tools/postgres-language-server/Cargo.toml",
        "tools/postgres-language-server/Cargo.lock",
        "tools/postgres-language-server/build.rs",
        "tools/package/src/main.rs",
        "mise.toml",
        ".cargo/config.toml",
    ] {
        name.hash(&mut hash);
        if root.join(name).is_file() {
            fs::read(root.join(name))?.hash(&mut hash);
        }
    }
    hash_tree(&root.join("tools/postgres-language-server/src"), &mut hash)?;
    Ok(format!("{:016x}", hash.finish()))
}
fn server_compiler(root: &Path) -> Result<Vec<u8>> {
    let compiler = Command::new("mise")
        .current_dir(root)
        .args(["exec", "rust@stable", "--", "rustc", "-vV"])
        .output()?;
    if !compiler.status.success() {
        return Err("Cannot identify the language-server compiler".into());
    }
    Ok(compiler.stdout)
}
fn server_build_fingerprint(root: &Path) -> Result<String> {
    server_source_fingerprint(root, &server_compiler(root)?)
}
fn compiler_host(compiler: &[u8]) -> Result<&str> {
    std::str::from_utf8(compiler)?
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .filter(|host| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        })
        .ok_or_else(|| "Cannot identify the native language-server target".into())
}
fn build_servers(root: &Path) -> Result<()> {
    let sqlite = root.join(format!(
        "target/lsp-tools/bin/syntaqlite{}",
        env::consts::EXE_SUFFIX
    ));
    if !version_matches(&sqlite, SQLITE_VERSION) {
        run(Command::new("mise")
            .current_dir(root)
            .args(["install", "cargo:syntaqlite-cli"]))?;
        let located = Command::new("mise")
            .current_dir(root)
            .args(["which", "syntaqlite"])
            .output()?;
        if !located.status.success() {
            return Err("Cannot locate the mise-managed syntaqlite executable".into());
        }
        let source = PathBuf::from(String::from_utf8(located.stdout)?.trim());
        if !version_matches(&source, SQLITE_VERSION) {
            return Err("The mise syntaqlite pin must match the packaging version".into());
        }
        fs::create_dir_all(sqlite.parent().ok_or("Missing staging directory")?)?;
        copy_atomic(&source, &sqlite)?;
    }
    let pg = root.join(format!(
        "target/pg-language-server/release/rustable-postgres-language-server{}",
        env::consts::EXE_SUFFIX
    ));
    let compiler = server_compiler(root)?;
    let host = compiler_host(&compiler)?;
    let fingerprint = server_source_fingerprint(root, &compiler)?;
    let marker = root.join("target/pg-language-server/build-fingerprint.txt");
    if !pg.is_file() || fs::read_to_string(&marker).ok().as_deref() != Some(fingerprint.as_str()) {
        run(Command::new("mise")
            .current_dir(root)
            .args(["install", "tree-sitter", "node"]))?;
        run(Command::new("mise").current_dir(root).args([
            "exec",
            "rust@stable",
            "node@22.23.2",
            "--",
            "cargo",
            "build",
            "--locked",
            "--manifest-path",
            "tools/postgres-language-server/Cargo.toml",
            "--release",
            // This helper packages a native app. An explicit target overrides
            // Cargo environment/config defaults and makes the output unambiguous.
            "--target",
            host,
            "--target-dir",
            "target/pg-language-server",
        ]))?;
        let built = root
            .join("target/pg-language-server")
            .join(host)
            .join("release")
            .join(format!(
                "rustable-postgres-language-server{}",
                env::consts::EXE_SUFFIX
            ));
        require(
            &built,
            "language-server build did not produce its native executable",
        )?;
        fs::create_dir_all(pg.parent().ok_or("Missing server staging directory")?)?;
        copy_atomic(&built, &pg)?;
        fs::write(marker, fingerprint)?;
    }
    require(&pg, "run mise run build-lsps")?;
    println!("Pinned language servers ready (existing binaries reused).");
    Ok(())
}
fn metadata(manifest: &Path) -> Result<Value> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "Cargo metadata failed for {}: {}",
            manifest.display(),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}
fn registry_manifest(root: &Path) -> Result<PathBuf> {
    if let Some(manifest) = find_registry_manifest()? {
        return Ok(manifest);
    }
    // A syntaqlite binary restored from mise's tool cache was never compiled in
    // this job, so its sources are absent. Fetch the exact pinned crate through
    // Cargo (checksum-verified) instead of depending on a warm registry cache.
    let probe = root.join("target/syntaqlite-source-probe");
    fs::create_dir_all(probe.join("src"))?;
    fs::write(
        probe.join("Cargo.toml"),
        format!(
            "[package]\nname = \"syntaqlite-source-probe\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n\n[dependencies]\nsyntaqlite-cli = {{ version = \"={SQLITE_VERSION}\", default-features = false }}\n"
        ),
    )?;
    fs::write(probe.join("src/lib.rs"), "")?;
    run(Command::new("cargo")
        .current_dir(&probe)
        .args(["fetch", "--manifest-path"])
        .arg(probe.join("Cargo.toml")))?;
    find_registry_manifest()?.ok_or_else(|| {
        format!(
            "Pinned syntaqlite {SQLITE_VERSION} Cargo sources unavailable after cargo fetch in {}.",
            probe.display()
        )
        .into()
    })
}
fn find_registry_manifest() -> Result<Option<PathBuf>> {
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                env::var_os("HOME")
                    .or_else(|| env::var_os("USERPROFILE"))
                    .expect("user home"),
            )
            .join(".cargo")
        });
    let registries = cargo_home.join("registry/src");
    if !registries.is_dir() {
        return Ok(None);
    }
    for entry in fs::read_dir(registries)? {
        let candidate = entry?
            .path()
            .join(format!("syntaqlite-cli-{SQLITE_VERSION}/Cargo.toml"));
        if candidate.is_file() {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}
fn is_notice(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "COPYRIGHT",
        "NOTICE",
        "UNLICENSE",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}
fn source_notice_files(package: &Value) -> Result<Vec<PathBuf>> {
    let manifest = PathBuf::from(
        package["manifest_path"]
            .as_str()
            .ok_or("Missing package manifest path")?,
    );
    let directory = manifest.parent().ok_or("Missing package directory")?;
    let mut roots = vec![directory.to_owned()];
    // Git workspace packages inherit notices from their checkout root. Only walk
    // bounded ancestors inside the exact Cargo checkout named by metadata.
    if package["source"]
        .as_str()
        .is_some_and(|source| source.starts_with("git+"))
    {
        for ancestor in directory.ancestors().skip(1).take(6) {
            if ancestor
                .parent()
                .is_some_and(|parent| parent.file_name().is_some_and(|name| name == "checkouts"))
            {
                break;
            }
            roots.push(ancestor.to_owned());
        }
    }
    let mut files = Vec::new();
    if let Some(file) = package["license_file"].as_str() {
        let path = directory.join(file);
        if path.is_file() {
            files.push(path);
        }
    }
    for directory in roots {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            if entry.file_type()?.is_file() && is_notice(&entry.file_name().to_string_lossy()) {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}
fn font_notices(root: &Path, destination: &Path) -> Result<()> {
    let arabic = destination.join("NotoSansArabic");
    fs::create_dir_all(&arabic)?;
    for name in ["NotoSansArabic-OFL.txt", "README.md"] {
        fs::copy(root.join("assets/fonts").join(name), arabic.join(name))?;
    }
    let target = destination.join("NotoEmoji");
    fs::create_dir_all(&target)?;
    for name in ["NotoEmoji-OFL.txt", "README.md"] {
        fs::copy(root.join("assets/fonts").join(name), target.join(name))?;
    }
    let inter = destination.join("Inter");
    fs::create_dir_all(&inter)?;
    for name in ["Inter-OFL.txt", "README.md"] {
        fs::copy(root.join("assets/fonts").join(name), inter.join(name))?;
    }
    Ok(())
}
fn icon_notices(root: &Path, destination: &Path) -> Result<()> {
    for (folder, name) in [("lucide", "Lucide"), ("databases", "DatabaseIcons")] {
        let target = destination.join(name);
        fs::create_dir_all(&target)?;
        for entry in fs::read_dir(root.join("assets/icons").join(folder))? {
            let entry = entry?;
            let file = entry.file_name();
            let name = file.to_string_lossy();
            if entry.file_type()?.is_file()
                && (is_notice(&name) || name == "README.md" || name == "SOURCES.json")
            {
                fs::copy(entry.path(), target.join(file))?;
            }
        }
    }
    Ok(())
}
fn notices(root: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    font_notices(root, destination)?;
    icon_notices(root, destination)?;
    copy_tree(
        &root.join("assets/redis"),
        &destination.join("redis-command-metadata"),
    )?;
    for name in [
        "UPSTREAM.md",
        "postgres-language-server-0.28.1-MIT.txt",
        "syntaqlite-0.13.3-Apache-2.0-and-SQLite.txt",
    ] {
        fs::copy(
            root.join("packaging/licenses").join(name),
            destination.join(name),
        )?;
    }
    let manifests = [
        root.join("Cargo.toml"),
        root.join("tools/postgres-language-server/Cargo.toml"),
        registry_manifest(root)?,
    ];
    let mut packages = BTreeMap::new();
    for manifest in manifests {
        for package in metadata(&manifest)?["packages"]
            .as_array()
            .ok_or("No metadata packages")?
        {
            packages.insert(
                package["id"]
                    .as_str()
                    .ok_or("Missing package ID")?
                    .to_owned(),
                package.clone(),
            );
        }
    }
    let mut inventory = Vec::new();
    for (index, (id, package)) in packages.into_iter().enumerate() {
        let name = package["name"].as_str().unwrap_or("unknown");
        let version = package["version"].as_str().unwrap_or("unknown");
        let relative = format!("dependencies/{name}-{version}-{index}");
        let files = source_notice_files(&package)?;
        let mut copied = Vec::new();
        for (file_index, file) in files.into_iter().enumerate() {
            let filename = format!(
                "{file_index}-{}",
                file.file_name().unwrap().to_string_lossy()
            );
            let target = destination.join(&relative);
            fs::create_dir_all(&target)?;
            fs::copy(&file, target.join(&filename))?;
            copied.push(format!("{relative}/{filename}"));
        }
        inventory.push(json!({"package": id, "name":name,"version":version,"license":package["license"],"source":package["source"],"notices":copied}));
    }
    fs::write(
        destination.join("cargo-dependencies.json"),
        serde_json::to_vec_pretty(&inventory)?,
    )?;
    Ok(())
}
fn validate_servers(root: &Path) -> Result<()> {
    let sqlite = root.join(format!(
        "target/lsp-tools/bin/syntaqlite{}",
        env::consts::EXE_SUFFIX
    ));
    let pg = root.join(format!(
        "target/pg-language-server/release/rustable-postgres-language-server{}",
        env::consts::EXE_SUFFIX
    ));
    require(&sqlite, "run mise run build-lsps")?;
    require(&pg, "run mise run build-lsps")?;
    let fingerprint = server_build_fingerprint(root)?;
    if fs::read_to_string(root.join("target/pg-language-server/build-fingerprint.txt"))
        .ok()
        .as_deref()
        != Some(fingerprint.as_str())
    {
        return Err(
            "Bundled PostgreSQL language server is stale or unverified; run mise run build-lsps"
                .into(),
        );
    }
    if !version_matches(&sqlite, SQLITE_VERSION) {
        return Err(
            "Bundled syntaqlite version mismatch; expected 0.13.3. Run mise run build-lsps.".into(),
        );
    }
    Ok(())
}
fn bundle(root: &Path, binary: &Path, destination: &Path, plist: &Path) -> Result<()> {
    let sqlite = root.join(format!(
        "target/lsp-tools/bin/syntaqlite{}",
        env::consts::EXE_SUFFIX
    ));
    let pg = root.join(format!(
        "target/pg-language-server/release/rustable-postgres-language-server{}",
        env::consts::EXE_SUFFIX
    ));
    let icon = root.join("assets/Rustable.icns");
    let jdbc = root.join("target/jdbc");
    // Validate everything before touching an existing application bundle.
    for (path, reason) in [
        (binary, "build Rustable first"),
        (sqlite.as_path(), "run mise run build-lsps"),
        (pg.as_path(), "run mise run build-lsps"),
        (plist, "provide a valid Info.plist"),
        (icon.as_path(), "provide the Rustable application icon"),
    ] {
        require(path, reason)?;
    }
    for name in [
        "rustable-jdbc.jar",
        "drivers/oracle.jar",
        "drivers/vertica.jar",
        "drivers/dameng.jar",
        "runtime/bin/java",
        "licenses/README.txt",
    ] {
        require(&jdbc.join(name), "run mise run build-jdbc")?;
    }
    validate_servers(root)?;
    let license_dir = root.join("target/bundle-licenses");
    notices(root, &license_dir)?;
    let contents = destination.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources"))?;
    copy_atomic(binary, &contents.join("MacOS/rustable"))?;
    copy_atomic(&sqlite, &contents.join("MacOS/syntaqlite"))?;
    copy_atomic(
        &pg,
        &contents.join("MacOS/rustable-postgres-language-server"),
    )?;
    copy_atomic(plist, &contents.join("Info.plist"))?;
    copy_atomic(&icon, &contents.join("Resources/Rustable.icns"))?;
    copy_tree(&license_dir, &contents.join("Resources/Licenses"))?;
    replace_tree(&jdbc, &contents.join("Resources/jdbc"))?;
    println!(
        "Bundled Rustable and both required language servers: {}",
        destination.display()
    );
    Ok(())
}
fn copy_atomic(source: &Path, destination: &Path) -> Result<()> {
    if source
        .canonicalize()
        .ok()
        .zip(destination.canonicalize().ok())
        .is_some_and(|(source, destination)| source == destination)
    {
        return Ok(());
    }
    let name = destination
        .file_name()
        .ok_or("Destination filename missing")?
        .to_string_lossy();
    let temporary =
        destination.with_file_name(format!(".{name}.replacement-{}", std::process::id()));
    fs::copy(source, &temporary)?;
    if let Err(error) = fs::rename(&temporary, destination) {
        let _ = fs::remove_file(temporary);
        return Err(error.into());
    }
    Ok(())
}

// Runtime upgrades must not retain jars or native libraries from an older JDK.
// Stage a complete tree first and retain the previous tree until installation succeeds.
fn replace_tree(source: &Path, destination: &Path) -> Result<()> {
    let name = destination
        .file_name()
        .ok_or("Destination directory missing")?
        .to_string_lossy();
    let staged = destination.with_file_name(format!(".{name}.staged-{}", std::process::id()));
    let previous = destination.with_file_name(format!(".{name}.previous-{}", std::process::id()));
    fs::create_dir(&staged)?;
    if let Err(error) = copy_tree(source, &staged) {
        let _ = fs::remove_dir_all(&staged);
        return Err(error);
    }
    let replacing = destination.exists();
    if previous.exists() {
        let _ = fs::remove_dir_all(&staged);
        return Err(
            "Previous runtime staging path already exists; inspect it before retrying".into(),
        );
    }
    if replacing && let Err(error) = fs::rename(destination, &previous) {
        let _ = fs::remove_dir_all(&staged);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&staged, destination) {
        if replacing {
            fs::rename(&previous, destination)?;
        }
        let _ = fs::remove_dir_all(&staged);
        return Err(error.into());
    }
    if replacing {
        fs::remove_dir_all(previous)?;
    }
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let root = root();
    match args.first().map(String::as_str) {
        Some("configure-updates") if args.len() == 5 => updates::configure(Path::new(&args[1]), Path::new(&args[2]), &args[3], &args[4]),
        Some("build-lsps") => build_servers(&root),
        Some("validate-lsps") => validate_servers(&root),
        Some("licenses") => notices(&root, &root.join("target/bundle-licenses")),
        Some("bundle") => bundle(&root, &args.get(1).map(PathBuf::from).unwrap_or(root.join("target/release/rustable")), &args.get(2).map(PathBuf::from).unwrap_or(root.join("target/Rustable.app")), &args.get(3).map(PathBuf::from).unwrap_or(root.join("packaging/macos/Info.plist"))),
        _ => Err("Usage: rustable-package build-lsps | validate-lsps | licenses | bundle [app-binary] [output.app] [Info.plist] | configure-updates <app> <Sparkle.framework> <https-feed> <public-key>".into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_server_target_requires_an_explicit_compiler_host() {
        assert_eq!(
            compiler_host(b"rustc 1.99\nhost: aarch64-apple-darwin\nrelease: 1.99\n").unwrap(),
            "aarch64-apple-darwin"
        );
        assert!(compiler_host(b"release: 1.99\n").is_err());
        assert!(compiler_host(b"host: ../../stale\n").is_err());
        assert!(compiler_host(b"host: \n").is_err());
    }
    #[test]
    fn server_cache_tracks_lockfile_sources_and_compiler() {
        let base = env::temp_dir().join(format!(
            "rustable-server-fingerprint-{}",
            std::process::id()
        ));
        let project = base.join("tools/postgres-language-server");
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(project.join("src/main.rs"), "source version one").unwrap();
        fs::write(project.join("Cargo.lock"), "old vulnerable dependency").unwrap();
        let first = server_source_fingerprint(&base, b"compiler-one").unwrap();
        assert_eq!(
            first,
            server_source_fingerprint(&base, b"compiler-one").unwrap()
        );
        fs::write(project.join("Cargo.lock"), "patched dependency").unwrap();
        let patched = server_source_fingerprint(&base, b"compiler-one").unwrap();
        assert_ne!(first, patched);
        fs::write(project.join("src/main.rs"), "source version two").unwrap();
        let source_changed = server_source_fingerprint(&base, b"compiler-one").unwrap();
        assert_ne!(patched, source_changed);
        assert_ne!(
            source_changed,
            server_source_fingerprint(&base, b"compiler-two").unwrap()
        );
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn runtime_replacement_removes_stale_files_and_preserves_previous_on_copy_failure() {
        let base = env::temp_dir().join(format!("rustable-runtime-tree-{}", std::process::id()));
        let source = base.join("source");
        let destination = base.join("installed");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("current.jar"), "current").unwrap();
        fs::write(destination.join("obsolete.jar"), "old").unwrap();
        replace_tree(&source, &destination).unwrap();
        assert!(!destination.join("obsolete.jar").exists());
        assert_eq!(
            fs::read_to_string(destination.join("current.jar")).unwrap(),
            "current"
        );
        assert!(replace_tree(&base.join("missing"), &destination).is_err());
        assert_eq!(
            fs::read_to_string(destination.join("current.jar")).unwrap(),
            "current"
        );
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn font_license_and_provenance_are_packaged_without_font_binary() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let destination =
            env::temp_dir().join(format!("rustable-font-notices-{}", std::process::id()));
        font_notices(root, &destination).unwrap();
        for name in ["NotoEmoji-OFL.txt", "README.md"] {
            assert_eq!(
                fs::read(destination.join("NotoEmoji").join(name)).unwrap(),
                fs::read(root.join("assets/fonts").join(name)).unwrap()
            );
        }
        assert!(!destination.join("NotoEmoji/NotoEmoji.ttf").exists());
        assert_eq!(
            fs::read(destination.join("NotoSansArabic/NotoSansArabic-OFL.txt")).unwrap(),
            fs::read(root.join("assets/fonts/NotoSansArabic-OFL.txt")).unwrap()
        );
        assert_eq!(
            fs::read(destination.join("Inter/Inter-OFL.txt")).unwrap(),
            fs::read(root.join("assets/fonts/Inter-OFL.txt")).unwrap()
        );
        fs::remove_dir_all(destination).unwrap();
    }

    #[test]
    fn missing_inputs_fail_before_bundle_mutation() {
        let base = env::temp_dir().join(format!("rustable-package-test-{}", std::process::id()));
        let destination = base.join("Existing.app");
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("keep"), "existing").unwrap();
        assert!(
            bundle(
                &base,
                &base.join("missing"),
                &destination,
                &base.join("Info.plist")
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(destination.join("keep")).unwrap(),
            "existing"
        );
        fs::remove_dir_all(base).unwrap();
    }
    #[test]
    fn atomic_replacement_preserves_existing_open_inode_and_same_path_is_safe() {
        use std::io::Read;
        let base = env::temp_dir().join(format!("rustable-package-atomic-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let source = base.join("new");
        let destination = base.join("running");
        fs::write(&source, "new executable").unwrap();
        fs::write(&destination, "old executable").unwrap();
        let mut old = fs::File::open(&destination).unwrap();
        copy_atomic(&source, &destination).unwrap();
        let mut original = String::new();
        old.read_to_string(&mut original).unwrap();
        assert_eq!(original, "old executable");
        assert_eq!(fs::read_to_string(&destination).unwrap(), "new executable");
        copy_atomic(&destination, &destination).unwrap();
        assert_eq!(fs::read_to_string(&destination).unwrap(), "new executable");
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn only_explicit_notice_names_match() {
        assert!(is_notice("LICENSE-MIT"));
        assert!(is_notice("COPYING"));
        assert!(!is_notice("README.md"));
        assert!(!is_notice("private.key"));
    }
}
