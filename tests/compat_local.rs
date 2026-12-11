//! 三种本地兼容包的 provides 解析、依赖预检和 DT_NEEDED 闭包测试。
//!
//! fixture 来自 `tests/fixtures/libevil.so`：通过等长字符串替换改出
//! “提供 libdep.so 且自依赖”的 provider，以及“需要 libdep.so”的 consumer。

mod common;

use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;
use std::process::{Command, Output};

use flate2::write::GzEncoder;
use flate2::Compression;
use rpm::{Dependency, FileOptions, PackageBuilder};
use tar::{Builder, Header};
use tempfile::TempDir;
use xrpkg::capability::Version;
use xrpkg::ecosystem::{Ecosystem, RequirementKind};
use xrpkg::solver::SelectedPackage;
use xrpkg::state::{LocalDb, PackageInstall};

const ELF: &[u8] = include_bytes!("fixtures/libevil.so");

/// 在字节串中替换 NUL 结尾的字符串；新串不能比旧串长。
fn replace_nul(bytes: &mut [u8], old: &[u8], new: &[u8]) {
    assert!(new.len() <= old.len());
    let position = bytes
        .windows(old.len())
        .position(|window| window == old)
        .unwrap_or_else(|| panic!("找不到待替换字符串 {:?}", String::from_utf8_lossy(old)));
    bytes[position..position + new.len()].copy_from_slice(new);
    for byte in &mut bytes[position + new.len()..position + old.len() + 1] {
        *byte = 0;
    }
}

/// provider：SONAME 和 DT_NEEDED 都是 libdep.so（自依赖，闭包由自身满足）。
fn provider_elf() -> Vec<u8> {
    let mut bytes = ELF.to_vec();
    replace_nul(&mut bytes, b"libevil.so", b"libdep.so");
    replace_nul(&mut bytes, b"libc.so.6", b"libdep.so");
    bytes
}

/// consumer：DT_NEEDED 改为 libdep.so。
fn consumer_elf() -> Vec<u8> {
    let mut bytes = ELF.to_vec();
    replace_nul(&mut bytes, b"libc.so.6", b"libdep.so");
    bytes
}

fn tar_bytes(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    for (path, contents, mode) in entries {
        let mut header = Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(*mode);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    builder.into_inner().unwrap()
}

/// 用统一前缀写 TAR；避免为 `./` 前缀泄漏字符串。
fn tar_with_prefix(files: &[(&str, &[u8], u32)], prefix: &str) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    for (path, contents, mode) in files {
        let path = format!("{prefix}{path}");
        let mut header = Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(*mode);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    builder.into_inner().unwrap()
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn append_ar(builder: &mut ar::Builder<File>, name: &[u8], data: &[u8]) {
    let header = ar::Header::new(name.to_vec(), data.len() as u64);
    builder.append(&header, Cursor::new(data)).unwrap();
}

fn write_deb(
    path: &Path,
    name: &str,
    version: &str,
    files: &[(&str, &[u8], u32)],
    depends: Option<&str>,
    provides: Option<&str>,
) {
    let mut control =
        format!("Package: {name}\nVersion: {version}\nArchitecture: amd64\nDescription: fixture\n");
    if let Some(depends) = depends {
        control.push_str(&format!("Depends: {depends}\n"));
    }
    if let Some(provides) = provides {
        control.push_str(&format!("Provides: {provides}\n"));
    }
    let control_tar = tar_bytes(&[("./control", control.as_bytes(), 0o644)]);
    let data_tar = tar_with_prefix(files, "./");
    let file = File::create(path).unwrap();
    let mut builder = ar::Builder::new(file);
    append_ar(&mut builder, b"debian-binary", b"2.0\n");
    append_ar(&mut builder, b"control.tar.gz", &gzip(&control_tar));
    append_ar(&mut builder, b"data.tar.gz", &gzip(&data_tar));
    builder.into_inner().unwrap();
}

fn write_rpm(
    path: &Path,
    name: &str,
    version: &str,
    files: &[(&str, &[u8], u32)],
    requires: &[&str],
    provides: &[&str],
) {
    let mut builder = PackageBuilder::new(name, version, "MIT", "x86_64", "fixture");
    builder.release("1");
    for requirement in requires {
        builder.requires(Dependency::any(*requirement));
    }
    for provide in provides {
        builder.provides(Dependency::any(*provide));
    }
    for (destination, contents, mode) in files {
        builder
            .with_file_contents(
                contents.to_vec(),
                FileOptions::new(*destination).permissions(*mode as u16),
            )
            .unwrap();
    }
    builder.build().unwrap().write_file(path).unwrap();
}

fn write_arch(
    path: &Path,
    name: &str,
    version: &str,
    files: &[(&str, &[u8], u32)],
    depends: &[&str],
    provides: &[&str],
) {
    let mut pkginfo = format!("pkgname = {name}\npkgver = {version}\n");
    for dependency in depends {
        pkginfo.push_str(&format!("depend = {dependency}\n"));
    }
    for provide in provides {
        pkginfo.push_str(&format!("provides = {provide}\n"));
    }
    let mut entries: Vec<(&str, &[u8], u32)> = vec![(".PKGINFO", pkginfo.as_bytes(), 0o644)];
    for (path, contents, mode) in files {
        entries.push((path, contents, *mode));
    }
    let tar = tar_bytes(&entries);
    let file = File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap();
}

fn write_xpkg(path: &Path, name: &str, version: &str, files: &[(&str, &[u8], u32)]) {
    let metadata = format!("name = \"{name}\"\nversion = \"{version}\"\nrequires = []\n");
    let mut entries: Vec<(String, &[u8], u32)> =
        vec![("metadata.toml".to_string(), metadata.as_bytes(), 0o644)];
    for (file, contents, mode) in files {
        entries.push((format!("files/{file}"), contents, *mode));
    }
    let mut builder = Builder::new(Vec::new());
    for (path, contents, mode) in &entries {
        let mut header = Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(*mode);
        builder.append_data(&mut header, path, *contents).unwrap();
    }
    let tar = builder.into_inner().unwrap();
    let file = File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap();
}

/// 原生 libc fixture：SONAME 改为 libc.so.6，供 Deb/RPM 跨生态兜底测试。
fn native_libc_elf() -> Vec<u8> {
    let mut bytes = ELF.to_vec();
    replace_nul(&mut bytes, b"libevil.so", b"libc.so.6");
    bytes
}

fn install(package: &Path, rootfs: &Path, database: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["install"])
        .arg(package)
        .arg("--root")
        .arg(rootfs)
        .arg("--db")
        .arg(database)
        .arg("--no-hooks")
        .args(extra)
        .env("XRPKG_ASCII", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn assert_success(output: &Output, label: &str) {
    assert!(
        output.status.success(),
        "{label} 失败\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn assert_failure_contains(output: &Output, needle: &str) {
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(needle), "stderr 不含 `{needle}`: {stderr}");
}

#[test]
fn deb_virtual_and_soname_are_satisfied_by_installed_provides() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let provider = temp.path().join("provider.deb");
    let consumer = temp.path().join("consumer.deb");
    write_deb(
        &provider,
        "provider-deb",
        "1.0-1",
        &[("usr/lib/libdep.so", &provider_elf(), 0o755)],
        None,
        Some("stack-virtual"),
    );
    write_deb(
        &consumer,
        "consumer-deb",
        "1.0-1",
        &[("usr/bin/consumer", &consumer_elf(), 0o755)],
        Some("stack-virtual"),
        None,
    );

    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 Deb provider",
    );
    assert_success(
        &install(&consumer, &rootfs, &database, &[]),
        "安装 Deb consumer",
    );

    let db = LocalDb::open(&database).unwrap();
    let provides = db.list_provides().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Deb
            && entry.key.kind == RequirementKind::Virtual
            && entry.key.name == "stack-virtual"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Deb
            && entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libdep.so"
            && entry.path.as_deref() == Some(Path::new("usr/lib/libdep.so"))));
}

#[test]
fn deb_missing_soname_fails_dt_needed_closure() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let consumer = temp.path().join("consumer.deb");
    write_deb(
        &consumer,
        "consumer-deb",
        "1.0-1",
        &[("usr/bin/consumer", &consumer_elf(), 0o755)],
        None,
        None,
    );

    let output = install(&consumer, &rootfs, &database, &[]);

    assert_failure_contains(&output, "libdep.so");
    assert_failure_contains(&output, "usr/bin/consumer");
}

#[test]
fn rpm_soname_requirement_is_satisfied_by_installed_provides() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let provider = temp.path().join("provider.rpm");
    let consumer = temp.path().join("consumer.rpm");
    write_rpm(
        &provider,
        "provider-rpm",
        "1.0",
        &[("/usr/lib/libdep.so", &provider_elf(), 0o755)],
        &[],
        &[],
    );
    write_rpm(
        &consumer,
        "consumer-rpm",
        "1.0",
        &[("/usr/bin/consumer", &consumer_elf(), 0o755)],
        &["libdep.so()(64bit)"],
        &[],
    );

    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 RPM provider",
    );
    assert_success(
        &install(&consumer, &rootfs, &database, &[]),
        "安装 RPM consumer",
    );

    let missing_root = temp.path().join("missing-root");
    let missing_db = temp.path().join("missing.db");
    let missing = install(&consumer, &missing_root, &missing_db, &[]);
    assert_failure_contains(&missing, "libdep.so");

    let skipped_root = temp.path().join("skipped-root");
    let skipped_db = temp.path().join("skipped.db");
    assert_success(
        &install(&consumer, &skipped_root, &skipped_db, &["--no-deps"]),
        "RPM consumer --no-deps",
    );
}

#[test]
fn arch_soname_dependency_is_resolved_from_provides() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let provider = temp.path().join("provider.pkg.tar.zst");
    let consumer = temp.path().join("consumer.pkg.tar.zst");
    write_arch(
        &provider,
        "provider-arch",
        "1.0-1",
        &[("./usr/lib/libdep.so", &provider_elf(), 0o755)],
        &[],
        &["libdep.so=1-64"],
    );
    write_arch(
        &consumer,
        "consumer-arch",
        "1.0-1",
        &[("./usr/bin/consumer", &consumer_elf(), 0o755)],
        &["libdep.so"],
        &[],
    );

    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 Arch provider",
    );
    assert_success(
        &install(&consumer, &rootfs, &database, &[]),
        "安装 Arch consumer",
    );

    let missing_root = temp.path().join("missing-root");
    let missing_db = temp.path().join("missing.db");
    let missing = install(&consumer, &missing_root, &missing_db, &[]);
    assert_failure_contains(&missing, "libdep.so");
}

#[test]
fn upgrade_replaces_provides_and_uninstall_removes_them() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let old = temp.path().join("provider-1.deb");
    let new = temp.path().join("provider-2.deb");
    write_deb(
        &old,
        "provider-deb",
        "1.0-1",
        &[("usr/lib/libdep.so", &provider_elf(), 0o755)],
        None,
        Some("old-virtual"),
    );
    write_deb(
        &new,
        "provider-deb",
        "2.0-1",
        &[("usr/lib/libdep.so", &provider_elf(), 0o755)],
        None,
        Some("new-virtual"),
    );

    assert_success(&install(&old, &rootfs, &database, &[]), "安装旧 provider");
    assert_success(&install(&new, &rootfs, &database, &[]), "升级 provider");

    let db = LocalDb::open(&database).unwrap();
    let provides = db.list_provides().unwrap();
    assert!(provides.iter().any(|entry| entry.key.name == "new-virtual"));
    assert!(!provides.iter().any(|entry| entry.key.name == "old-virtual"));

    drop(db);
    let output = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["--remove", "provider-deb", "--root"])
        .arg(&rootfs)
        .arg("--db")
        .arg(&database)
        .arg("--no-hooks")
        .output()
        .unwrap();
    assert_success(&output, "卸载 provider");

    let db = LocalDb::open(&database).unwrap();
    assert!(db.list_provides().unwrap().is_empty());
}

#[test]
fn native_libc_provides_satisfy_deb_and_rpm_soname() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let native = temp.path().join("glibc-2.44.xpkg");
    write_xpkg(
        &native,
        "glibc",
        "2.44",
        &[("usr/lib/libc.so.6", &native_libc_elf(), 0o755)],
    );
    assert_success(
        &install(&native, &rootfs, &database, &[]),
        "安装 native libc fixture",
    );

    let deb = temp.path().join("libc-consumer.deb");
    write_deb(
        &deb,
        "libc-consumer-deb",
        "1.0-1",
        &[("usr/bin/libc-consumer", ELF, 0o755)],
        None,
        None,
    );
    assert_success(
        &install(&deb, &rootfs, &database, &[]),
        "Deb 依赖 native libc.so.6",
    );

    let rpm = temp.path().join("libc-consumer.rpm");
    write_rpm(
        &rpm,
        "libc-consumer-rpm",
        "1.0",
        &[("/usr/bin/libc-consumer", ELF, 0o755)],
        &["libc.so.6()(64bit)", "rtld(GNU_HASH)"],
        &[],
    );
    assert_success(
        &install(&rpm, &rootfs, &database, &[]),
        "RPM 依赖 native libc.so.6",
    );

    let db = LocalDb::open(&database).unwrap();
    assert!(db
        .list_provides()
        .unwrap()
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Native
            && entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libc.so.6"));
}

#[test]
fn rpm_install_backfills_existing_native_libc_provides() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    std::fs::create_dir_all(rootfs.join("usr/lib")).unwrap();
    std::fs::write(rootfs.join("usr/lib/libc.so.6"), native_libc_elf()).unwrap();

    let mut db = LocalDb::open(&database).unwrap();
    db.commit(&[PackageInstall {
        ecosystem: Ecosystem::Native,
        package: SelectedPackage {
            name: "glibc".to_string(),
            version: Version::parse("2.44").unwrap(),
        },
        version_raw: "2.44".to_string(),
        origin: "native".to_string(),
        files: vec!["usr/lib/libc.so.6".to_string()],
        hooks: Vec::new(),
        provides: None,
    }])
    .unwrap();
    drop(db);

    let rpm = temp.path().join("consumer.rpm");
    write_rpm(
        &rpm,
        "consumer-rpm",
        "1.0",
        &[("/usr/bin/consumer", ELF, 0o755)],
        &["libc.so.6()(64bit)", "rtld(GNU_HASH)"],
        &[],
    );
    assert_success(
        &install(&rpm, &rootfs, &database, &[]),
        "RPM 依赖回填后的 native libc",
    );

    let db = LocalDb::open(&database).unwrap();
    assert!(db
        .list_provides()
        .unwrap()
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Native
            && entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libc.so.6"));
}

#[test]
fn rpm_fails_without_backfill_then_succeeds_after_scanning_native_libc() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");
    let mut db = LocalDb::open(&database).unwrap();
    db.commit(&[PackageInstall {
        ecosystem: Ecosystem::Native,
        package: SelectedPackage {
            name: "glibc".to_string(),
            version: Version::parse("2.44").unwrap(),
        },
        version_raw: "2.44".to_string(),
        origin: "native".to_string(),
        files: Vec::new(),
        hooks: Vec::new(),
        provides: None,
    }])
    .unwrap();
    drop(db);

    let rpm = temp.path().join("consumer.rpm");
    write_rpm(
        &rpm,
        "consumer-rpm",
        "1.0",
        &[("/usr/bin/consumer", ELF, 0o755)],
        &["libc.so.6()(64bit)", "rtld(GNU_HASH)"],
        &[],
    );
    let first = install(&rpm, &rootfs, &database, &[]);
    assert!(!first.status.success(), "没有 libc 文件时不应通过预检");

    std::fs::create_dir_all(rootfs.join("usr/lib")).unwrap();
    std::fs::write(rootfs.join("usr/lib/libc.so.6"), native_libc_elf()).unwrap();
    let mut db = LocalDb::open(&database).unwrap();
    db.commit(&[PackageInstall {
        ecosystem: Ecosystem::Native,
        package: SelectedPackage {
            name: "glibc".to_string(),
            version: Version::parse("2.44").unwrap(),
        },
        version_raw: "2.44".to_string(),
        origin: "native".to_string(),
        files: vec!["usr/lib/libc.so.6".to_string()],
        hooks: Vec::new(),
        provides: None,
    }])
    .unwrap();
    drop(db);

    assert_success(
        &install(&rpm, &rootfs, &database, &[]),
        "回填后 RPM 依赖 libc",
    );
}

#[test]
fn rpm_file_requires_bin_sh_from_installed_native_package() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let bash = temp.path().join("bash-5.2.xpkg");
    write_xpkg(
        &bash,
        "bash",
        "5.2",
        &[("bin/sh", b"#!/bin/sh\necho sh\n", 0o755)],
    );
    assert_success(&install(&bash, &rootfs, &database, &[]), "安装 native bash");

    let consumer = temp.path().join("needs-sh.rpm");
    write_rpm(
        &consumer,
        "needs-sh-rpm",
        "1.0",
        &[("/usr/bin/needs-sh", b"#!/bin/sh\n", 0o755)],
        &["/bin/sh"],
        &[],
    );
    assert_success(
        &install(&consumer, &rootfs, &database, &[]),
        "RPM 依赖 native bin/sh",
    );

    let missing_root = temp.path().join("missing-root");
    let missing_db = temp.path().join("missing.db");
    let missing = install(&consumer, &missing_root, &missing_db, &[]);
    assert_failure_contains(&missing, "/bin/sh");

    // 卸载 native bash 后，新的 /bin/sh 需求必须失败。
    let removed = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["remove", "bash", "--origin", "native", "--root"])
        .arg(&rootfs)
        .arg("--db")
        .arg(&database)
        .arg("--no-hooks")
        .output()
        .unwrap();
    assert_success(&removed, "卸载 native bash");

    let second = temp.path().join("needs-sh-2.rpm");
    write_rpm(
        &second,
        "needs-sh-rpm-2",
        "1.0",
        &[("/usr/bin/needs-sh-2", b"#!/bin/sh\n", 0o755)],
        &["/bin/sh"],
        &[],
    );
    let after_remove = install(&second, &rootfs, &database, &[]);
    assert_failure_contains(&after_remove, "/bin/sh");
}

#[test]
fn arch_file_provider_needs_cross_ecosystem_files_flag() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let arch_bash = temp.path().join("arch-bash-1.0-1.pkg.tar.zst");
    write_arch(
        &arch_bash,
        "arch-bash",
        "1.0-1",
        &[("./bin/sh", b"#!/bin/sh\n", 0o755)],
        &[],
        &[],
    );
    assert_success(
        &install(&arch_bash, &rootfs, &database, &[]),
        "安装 Arch bin/sh provider",
    );

    let consumer = temp.path().join("needs-sh.rpm");
    write_rpm(
        &consumer,
        "needs-sh-rpm",
        "1.0",
        &[("/usr/bin/needs-sh", b"#!/bin/sh\n", 0o755)],
        &["/bin/sh"],
        &[],
    );
    let denied = install(&consumer, &rootfs, &database, &[]);
    assert_failure_contains(&denied, "/bin/sh");
    let stderr = String::from_utf8_lossy(&denied.stderr);
    assert!(
        stderr.contains("跨生态") || stderr.contains("cross-ecosystem"),
        "应说明跨生态策略: {stderr}"
    );

    assert_success(
        &install(
            &consumer,
            &rootfs,
            &database,
            &["--allow-cross-ecosystem-files"],
        ),
        "打开跨生态文件开关后安装 RPM consumer",
    );
}

#[test]
fn arch_soname_provider_needs_cross_ecosystem_soname_flag() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let provider = temp.path().join("arch-lib-1.0-1.pkg.tar.zst");
    write_arch(
        &provider,
        "arch-lib",
        "1.0-1",
        &[("./usr/lib/libdep.so", &provider_elf(), 0o755)],
        &[],
        &["libdep.so=1-64"],
    );
    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 Arch soname provider",
    );

    let consumer = temp.path().join("consumer.deb");
    write_deb(
        &consumer,
        "consumer-deb",
        "1.0-1",
        &[("usr/bin/consumer", &consumer_elf(), 0o755)],
        None,
        None,
    );
    let denied = install(&consumer, &rootfs, &database, &[]);
    assert_failure_contains(&denied, "libdep.so");

    assert_success(
        &install(
            &consumer,
            &rootfs,
            &database,
            &["--allow-cross-ecosystem-soname"],
        ),
        "打开跨生态 soname 开关后安装 Deb consumer",
    );
}

#[test]
fn debian_tilde_version_is_compared_by_dpkg_semantics() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let provider = temp.path().join("provider-deb.deb");
    write_deb(
        &provider,
        "provider-deb",
        "1.0~rc1-1",
        &[("usr/share/provider/readme", b"provider\n", 0o644)],
        None,
        Some("stack-virtual (= 1.0~rc1-1)"),
    );
    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 rc provider",
    );

    let old = temp.path().join("consumer-old.deb");
    write_deb(
        &old,
        "consumer-old",
        "1.0-1",
        &[("usr/bin/consumer-old", b"#!/bin/sh\n", 0o755)],
        Some("stack-virtual (>= 1.0)"),
        None,
    );
    let denied = install(&old, &rootfs, &database, &[]);
    assert_failure_contains(&denied, "stack-virtual");

    let new = temp.path().join("consumer-new.deb");
    write_deb(
        &new,
        "consumer-new",
        "1.0-1",
        &[("usr/bin/consumer-new", b"#!/bin/sh\n", 0o755)],
        Some("stack-virtual (>= 1.0~rc1)"),
        None,
    );
    assert_success(
        &install(&new, &rootfs, &database, &[]),
        ">= 1.0~rc1 应接受 rc 版本",
    );
}

#[test]
fn rpm_tilde_version_is_compared_by_rpmvercmp_semantics() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let provider = temp.path().join("provider-rpm.rpm");
    write_rpm(
        &provider,
        "provider-rpm",
        "1.0~rc1",
        &[("/usr/share/provider/readme", b"provider\n", 0o644)],
        &[],
        &[],
    );
    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 RPM rc provider",
    );

    let old = temp.path().join("consumer-old.rpm");
    write_rpm(
        &old,
        "consumer-old-rpm",
        "1.0",
        &[("/usr/bin/consumer-old", b"#!/bin/sh\n", 0o755)],
        &["provider-rpm >= 1.0"],
        &[],
    );
    let denied = install(&old, &rootfs, &database, &[]);
    assert_failure_contains(&denied, "provider-rpm");

    let new = temp.path().join("consumer-new.rpm");
    write_rpm(
        &new,
        "consumer-new-rpm",
        "1.0",
        &[("/usr/bin/consumer-new", b"#!/bin/sh\n", 0o755)],
        &["provider-rpm >= 1.0~rc1"],
        &[],
    );
    assert_success(
        &install(&new, &rootfs, &database, &[]),
        "RPM >= 1.0~rc1 应接受 rc 版本",
    );
}

#[test]
fn arch_letter_versions_follow_pacman_semantics() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let provider = temp.path().join("provider-arch.pkg.tar.zst");
    write_arch(
        &provider,
        "provider-arch",
        "1.0a-1",
        &[("./usr/share/provider/readme", b"provider\n", 0o644)],
        &[],
        &[],
    );
    assert_success(
        &install(&provider, &rootfs, &database, &[]),
        "安装 Arch 字母版本 provider",
    );

    let old = temp.path().join("consumer-old.pkg.tar.zst");
    write_arch(
        &old,
        "consumer-old-arch",
        "1.0-1",
        &[("./usr/bin/consumer-old", b"#!/bin/sh\n", 0o755)],
        &["provider-arch>=1.0b"],
        &[],
    );
    let denied = install(&old, &rootfs, &database, &[]);
    assert_failure_contains(&denied, "provider-arch");

    let new = temp.path().join("consumer-letter.pkg.tar.zst");
    write_arch(
        &new,
        "consumer-letter-arch",
        "1.0b-1",
        &[("./usr/bin/consumer-letter", b"#!/bin/sh\n", 0o755)],
        &["provider-arch>=1.0a"],
        &[],
    );
    assert_success(
        &install(&new, &rootfs, &database, &[]),
        "Arch >= 1.0a 应接受 1.0a 版本",
    );
}

#[test]
fn no_native_baseline_disables_soname_and_file_fallback() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let glibc = temp.path().join("glibc-2.44.xpkg");
    write_xpkg(
        &glibc,
        "glibc",
        "2.44",
        &[("usr/lib/libc.so.6", &native_libc_elf(), 0o755)],
    );
    assert_success(
        &install(&glibc, &rootfs, &database, &[]),
        "安装 native glibc",
    );

    let bash = temp.path().join("bash-5.2.xpkg");
    write_xpkg(&bash, "bash", "5.2", &[("bin/sh", b"#!/bin/sh\n", 0o755)]);
    assert_success(&install(&bash, &rootfs, &database, &[]), "安装 native bash");

    // soname 默认由 native 兜底。
    let deb = temp.path().join("libc-consumer.deb");
    write_deb(
        &deb,
        "libc-consumer-deb",
        "1.0-1",
        &[("usr/bin/libc-consumer", ELF, 0o755)],
        None,
        None,
    );
    assert_success(
        &install(&deb, &rootfs, &database, &[]),
        "默认 Deb libc 兜底",
    );

    let deb_strict = temp.path().join("libc-consumer-2.deb");
    write_deb(
        &deb_strict,
        "libc-consumer-deb-2",
        "1.0-1",
        &[("usr/bin/libc-consumer-2", ELF, 0o755)],
        None,
        None,
    );
    let denied = install(&deb_strict, &rootfs, &database, &["--no-native-baseline"]);
    assert_failure_contains(&denied, "libc.so.6");
    assert_failure_contains(&denied, "baseline");

    // RPM soname 同样受 --no-native-baseline 约束。
    let rpm_libc = temp.path().join("libc-consumer.rpm");
    write_rpm(
        &rpm_libc,
        "libc-consumer-rpm",
        "1.0",
        &[("/usr/bin/libc-consumer", ELF, 0o755)],
        &["libc.so.6()(64bit)"],
        &[],
    );
    let denied = install(&rpm_libc, &rootfs, &database, &["--no-native-baseline"]);
    assert_failure_contains(&denied, "libc.so.6");

    // 文件路径默认由 native 兜底。
    let rpm = temp.path().join("needs-sh.rpm");
    write_rpm(
        &rpm,
        "needs-sh-rpm",
        "1.0",
        &[("/usr/bin/needs-sh", b"#!/bin/sh\n", 0o755)],
        &["/bin/sh"],
        &[],
    );
    assert_success(
        &install(&rpm, &rootfs, &database, &[]),
        "默认 RPM /bin/sh 兜底",
    );

    let rpm_strict = temp.path().join("needs-sh-2.rpm");
    write_rpm(
        &rpm_strict,
        "needs-sh-rpm-2",
        "1.0",
        &[("/usr/bin/needs-sh-2", b"#!/bin/sh\n", 0o755)],
        &["/bin/sh"],
        &[],
    );
    let denied = install(&rpm_strict, &rootfs, &database, &["--no-native-baseline"]);
    assert_failure_contains(&denied, "/bin/sh");
}
