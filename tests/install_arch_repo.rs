use std::fs;
use std::path::Path;
use std::process::Command;

use sha2::{Digest, Sha256};
use tar::{Builder, EntryType, Header};
use tempfile::TempDir;
use xrpkg::repo::{self, RepoPackage};
use xrpkg::state::LocalDb;

mod common;

const BASE_ELF: &[u8] = include_bytes!("fixtures/libevil.so");
const PKGINFO: &str = "pkgname = arch-hello\npkgver = 1.0-1\narch = x86_64\ndepend = glibc\n";

fn sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn append(builder: &mut Builder<Vec<u8>>, path: &str, contents: &[u8], mode: u32) {
    let mut header = Header::new_gnu();
    header.set_size(contents.len() as u64);
    header.set_mode(mode);
    builder.append_data(&mut header, path, contents).unwrap();
}

fn arch_package() -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    append(&mut builder, ".PKGINFO", PKGINFO.as_bytes(), 0o644);
    append(
        &mut builder,
        "usr/bin/arch-hello",
        b"#!/bin/sh\necho arch hello\n",
        0o755,
    );
    append(&mut builder, "usr/lib/libevil.so", BASE_ELF, 0o644);

    let mut symlink = Header::new_gnu();
    symlink.set_size(0);
    symlink.set_mode(0o777);
    symlink.set_entry_type(EntryType::Symlink);
    builder
        .append_link(&mut symlink, "usr/lib/libevil.so.1", "libevil.so")
        .unwrap();

    let tar = builder.into_inner().unwrap();
    zstd::stream::encode_all(&tar[..], 3).unwrap()
}

#[test]
fn installs_arch_package_from_repository_and_runs_it() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let repo_dir = temp.path().join("repo");
    let mirror = temp.path().join("mirror");
    fs::create_dir_all(&repo_dir).unwrap();
    fs::create_dir_all(&mirror).unwrap();

    let gpg = common::TestGpg::new(temp.path());
    let config = temp.path().join("repos.toml");
    common::write_config(&config, &[("repo", &repo_dir)], &gpg.keyring);

    let filename = "arch-hello-1.0-1-x86_64.pkg.tar.zst";
    let package = arch_package();
    fs::write(repo_dir.join(filename), &package).unwrap();
    fs::write(mirror.join(filename), &package).unwrap();
    repo::add_index_entries(
        &repo_dir,
        &[RepoPackage {
            name: "arch-hello".to_string(),
            version: "1.0-1".to_string(),
            requires: vec!["arch:glibc".to_string()],
            depends_raw: Some(vec!["glibc".to_string()]),
            provides: Some(vec![]),
            filename: filename.to_string(),
            sha256: sha256(&package),
            origin: Some("arch".to_string()),
        }],
    )
    .unwrap();
    gpg.sign_repo(&repo_dir);

    let mirrors = temp.path().join("mirrors.toml");
    fs::write(
        &mirrors,
        format!(
            "[[mirrors]]\nname = \"broken\"\nurl = \"{}\"\npriority = 1\n\n[[mirrors]]\nname = \"local\"\nurl = \"{}\"\npriority = 2\n",
            temp.path().join("missing").display(),
            mirror.display()
        ),
    )
    .unwrap();

    let db_path = temp.path().join("local.db");
    let rootfs = temp.path().join("rootfs");
    let cache = temp.path().join("cache");
    repo::update(&config, &cache).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args([
            "install",
            "arch-hello",
            "--config",
            config.to_str().unwrap(),
            "--mirrors",
            mirrors.to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
            "--root",
            rootfs.to_str().unwrap(),
            "--cache",
            cache.to_str().unwrap(),
            "--prefer-arch",
            "--no-deps",
        ])
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("从镜像 local 下载 Arch 包"), "{stdout}");
    assert!(stdout.contains("ABI 校验通过"), "{stdout}");
    assert!(stdout.contains("兼容轨道：已写入"), "{stdout}");
    assert!(stdout.contains("[arch]"), "{stdout}");
    assert!(!stderr.contains("回退旧路径"), "{stderr}");
    assert!(
        !stdout.contains("\x1b[") && !stderr.contains("\x1b["),
        "非 TTY 不应输出 ANSI 控制序列"
    );
    println!("--- install stdout ---\n{stdout}");
    println!("--- install stderr ---\n{stderr}");

    let run = Command::new(rootfs.join("usr/bin/arch-hello"))
        .output()
        .unwrap();
    assert!(run.status.success(), "运行安装后的脚本失败");
    assert_eq!(String::from_utf8_lossy(&run.stdout), "arch hello\n");
    assert_eq!(
        fs::read_link(rootfs.join("usr/lib/libevil.so.1")).unwrap(),
        Path::new("libevil.so")
    );
    assert!(rootfs.join("usr/lib/libevil.so").is_file());

    let db = LocalDb::open(&db_path).unwrap();
    let installed = db.list_installed().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "arch-hello");
    assert_eq!(installed[0].version_raw, "1.0-1");
    assert_eq!(installed[0].origin, "arch");
    let files = db
        .list_files(xrpkg::ecosystem::Ecosystem::Arch, "arch-hello")
        .unwrap();
    assert!(files.iter().any(|file| file == "usr/lib/libevil.so.1"));
    assert!(files.iter().any(|file| file == "usr/bin/arch-hello"));
}

fn replace_nul(bytes: &mut [u8], old: &[u8], new: &[u8]) {
    assert!(new.len() <= old.len());
    let position = bytes
        .windows(old.len())
        .position(|window| window == old)
        .unwrap();
    bytes[position..position + new.len()].copy_from_slice(new);
    for byte in &mut bytes[position + new.len()..position + old.len() + 1] {
        *byte = 0;
    }
}

fn provider_elf() -> Vec<u8> {
    let mut bytes = BASE_ELF.to_vec();
    replace_nul(&mut bytes, b"libevil.so", b"libdep.so");
    replace_nul(&mut bytes, b"libc.so.6", b"libdep.so");
    bytes
}

fn consumer_elf() -> Vec<u8> {
    let mut bytes = BASE_ELF.to_vec();
    replace_nul(&mut bytes, b"libc.so.6", b"libdep.so");
    bytes
}

fn arch_package_with(pkginfo: &str, files: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut builder = Builder::new(Vec::new());
    append(&mut builder, ".PKGINFO", pkginfo.as_bytes(), 0o644);
    for (path, contents, mode) in files {
        append(&mut builder, path, contents, *mode);
    }
    let tar = builder.into_inner().unwrap();
    zstd::stream::encode_all(&tar[..], 3).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn install_arch_cli(
    name: &str,
    config: &Path,
    mirrors: &Path,
    db_path: &Path,
    rootfs: &Path,
    cache: &Path,
) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args([
            "install",
            name,
            "--config",
            config.to_str().unwrap(),
            "--mirrors",
            mirrors.to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
            "--root",
            rootfs.to_str().unwrap(),
            "--cache",
            cache.to_str().unwrap(),
            "--prefer-arch",
        ])
        .output()
        .unwrap()
}

#[test]
fn installs_repository_arch_with_repository_provides_model() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let repo_dir = temp.path().join("repo");
    let mirror = temp.path().join("mirror");
    fs::create_dir_all(&repo_dir).unwrap();
    fs::create_dir_all(&mirror).unwrap();

    let gpg = common::TestGpg::new(temp.path());
    let config = temp.path().join("repos.toml");
    common::write_config(&config, &[("repo", &repo_dir)], &gpg.keyring);

    let provider_name = "arch-provider";
    let provider_file = "arch-provider-1.0-1-x86_64.pkg.tar.zst";
    let provider_pkg = arch_package_with(
        "pkgname = arch-provider\npkgver = 1.0-1\narch = x86_64\nprovides = libdep.so=1-64\n",
        &[("usr/lib/libdep.so", &provider_elf(), 0o755)],
    );
    let consumer_name = "arch-consumer";
    let consumer_file = "arch-consumer-1.0-1-x86_64.pkg.tar.zst";
    let consumer_pkg = arch_package_with(
        "pkgname = arch-consumer\npkgver = 1.0-1\narch = x86_64\ndepend = libdep.so=1-64\n",
        &[("usr/bin/consumer", &consumer_elf(), 0o755)],
    );

    for (file, package) in [
        (provider_file, &provider_pkg),
        (consumer_file, &consumer_pkg),
    ] {
        fs::write(repo_dir.join(file), package).unwrap();
        fs::write(mirror.join(file), package).unwrap();
    }
    repo::add_index_entries(
        &repo_dir,
        &[
            RepoPackage {
                name: provider_name.to_string(),
                version: "1.0-1".to_string(),
                requires: vec!["glibc".to_string()],
                depends_raw: Some(vec![]),
                provides: Some(vec!["libdep.so=1-64".to_string()]),
                filename: provider_file.to_string(),
                sha256: sha256(&provider_pkg),
                origin: Some("arch".to_string()),
            },
            RepoPackage {
                name: consumer_name.to_string(),
                version: "1.0-1".to_string(),
                requires: vec!["glibc".to_string()],
                depends_raw: Some(vec!["libdep.so=1-64".to_string()]),
                provides: Some(vec![]),
                filename: consumer_file.to_string(),
                sha256: sha256(&consumer_pkg),
                origin: Some("arch".to_string()),
            },
        ],
    )
    .unwrap();
    gpg.sign_repo(&repo_dir);

    let mirrors = temp.path().join("mirrors.toml");
    fs::write(
        &mirrors,
        format!(
            "[[mirrors]]\nname = \"local\"\nurl = \"{}\"\npriority = 1\n",
            mirror.display()
        ),
    )
    .unwrap();

    let db_path = temp.path().join("local.db");
    let rootfs = temp.path().join("rootfs");
    let cache = temp.path().join("cache");
    repo::update(&config, &cache).unwrap();

    let provider = install_arch_cli(provider_name, &config, &mirrors, &db_path, &rootfs, &cache);
    assert!(
        provider.status.success(),
        "provider stdout={}\nstderr={}",
        String::from_utf8_lossy(&provider.stdout),
        String::from_utf8_lossy(&provider.stderr)
    );
    let consumer = install_arch_cli(consumer_name, &config, &mirrors, &db_path, &rootfs, &cache);
    assert!(
        consumer.status.success(),
        "consumer stdout={}\nstderr={}",
        String::from_utf8_lossy(&consumer.stdout),
        String::from_utf8_lossy(&consumer.stderr)
    );

    let db = LocalDb::open(&db_path).unwrap();
    let provides = db.list_provides().unwrap();
    assert!(provides.iter().any(
        |entry| entry.key.ecosystem == xrpkg::ecosystem::Ecosystem::Arch
            && entry.key.kind == xrpkg::ecosystem::RequirementKind::Soname
            && entry.key.name == "libdep.so"
    ));
}

#[test]
fn v2_leaf_package_installs_without_fallback() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let repo_dir = temp.path().join("repo");
    let mirror = temp.path().join("mirror");
    fs::create_dir_all(&repo_dir).unwrap();
    fs::create_dir_all(&mirror).unwrap();

    let gpg = common::TestGpg::new(temp.path());
    let config = temp.path().join("repos.toml");
    common::write_config(&config, &[("repo", &repo_dir)], &gpg.keyring);

    let name = "arch-leaf";
    let filename = "arch-leaf-1.0-1-x86_64.pkg.tar.zst";
    let package = arch_package_with(
        "pkgname = arch-leaf\npkgver = 1.0-1\narch = x86_64\n",
        &[("usr/bin/leaf", b"#!/bin/sh\necho leaf\n", 0o755)],
    );
    fs::write(repo_dir.join(filename), &package).unwrap();
    fs::write(mirror.join(filename), &package).unwrap();
    repo::add_index_entries(
        &repo_dir,
        &[RepoPackage {
            name: name.to_string(),
            version: "1.0-1".to_string(),
            requires: vec![],
            depends_raw: Some(vec![]),
            provides: Some(vec![]),
            filename: filename.to_string(),
            sha256: sha256(&package),
            origin: Some("arch".to_string()),
        }],
    )
    .unwrap();
    gpg.sign_repo(&repo_dir);

    let mirrors = temp.path().join("mirrors.toml");
    fs::write(
        &mirrors,
        format!(
            "[[mirrors]]\nname = \"local\"\nurl = \"{}\"\npriority = 1\n",
            mirror.display()
        ),
    )
    .unwrap();
    let db_path = temp.path().join("local.db");
    let rootfs = temp.path().join("rootfs");
    let cache = temp.path().join("cache");
    repo::update(&config, &cache).unwrap();

    let output = install_arch_cli(name, &config, &mirrors, &db_path, &rootfs, &cache);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stdout={stdout}\nstderr={stderr}");
    assert!(stdout.contains("DT_NEEDED"), "{stdout}");
    assert!(!stderr.contains("回退旧路径"), "{stderr}");
    assert!(!stderr.contains("legacy path"), "{stderr}");
}

#[test]
fn v1_repository_index_is_rejected_then_v2_resync_installs() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let repo_dir = temp.path().join("repo");
    let mirror = temp.path().join("mirror");
    fs::create_dir_all(&repo_dir).unwrap();
    fs::create_dir_all(&mirror).unwrap();

    let gpg = common::TestGpg::new(temp.path());
    let config = temp.path().join("repos.toml");
    common::write_config(&config, &[("repo", &repo_dir)], &gpg.keyring);

    let filename = "arch-hello-1.0-1-x86_64.pkg.tar.zst";
    let package = arch_package();
    fs::write(repo_dir.join(filename), &package).unwrap();
    fs::write(mirror.join(filename), &package).unwrap();
    let index_path = repo_dir.join("xrpkg-repo.toml");
    fs::write(
        &index_path,
        format!(
            "format = 1\nname = \"repo\"\narch = \"x86_64\"\n\n[[packages]]\nname = \"arch-hello\"\nversion = \"1.0-1\"\nrequires = [\"glibc\"]\nfilename = \"{filename}\"\nsha256 = \"{}\"\norigin = \"arch\"\n",
            sha256(&package)
        ),
    )
    .unwrap();
    gpg.sign_repo(&repo_dir);

    // 模拟旧缓存：把它直接放进 cache/indexes，绕过 update。
    let cache = temp.path().join("cache");
    let indexes = cache.join("indexes");
    fs::create_dir_all(&indexes).unwrap();
    fs::copy(&index_path, indexes.join("repo.toml")).unwrap();
    fs::copy(
        xrpkg::sign::signature_path(&index_path),
        indexes.join("repo.toml.sig"),
    )
    .unwrap();

    let mirrors = temp.path().join("mirrors.toml");
    fs::write(
        &mirrors,
        format!(
            "[[mirrors]]\nname = \"local\"\nurl = \"{}\"\npriority = 1\n",
            mirror.display()
        ),
    )
    .unwrap();

    let db_path = temp.path().join("local.db");
    let rootfs = temp.path().join("rootfs");
    let install = || {
        Command::new(env!("CARGO_BIN_EXE_xrpkg"))
            .args([
                "install",
                "arch-hello",
                "--config",
                config.to_str().unwrap(),
                "--mirrors",
                mirrors.to_str().unwrap(),
                "--db",
                db_path.to_str().unwrap(),
                "--root",
                rootfs.to_str().unwrap(),
                "--cache",
                cache.to_str().unwrap(),
                "--prefer-arch",
                "--no-deps",
            ])
            .output()
            .unwrap()
    };

    let rejected = install();
    assert!(!rejected.status.success(), "v1 索引不应安装成功");
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert!(stderr.contains("v1 仓库索引已移除"), "{stderr}");
    assert!(stderr.contains("xrpkg sync"), "{stderr}");

    // 重新 sync 的覆盖式重建：替换索引为 v2，再 update 后重装。
    let index = repo::replace_arch_index_entries(
        &repo_dir,
        &[RepoPackage {
            name: "arch-hello".to_string(),
            version: "1.0-1".to_string(),
            requires: vec!["arch:glibc".to_string()],
            depends_raw: Some(vec!["glibc".to_string()]),
            provides: Some(vec![]),
            filename: filename.to_string(),
            sha256: sha256(&package),
            origin: Some("arch".to_string()),
        }],
    )
    .unwrap();
    assert_eq!(index.format, 2);
    gpg.sign_repo(&repo_dir);
    repo::update(&config, &cache).unwrap();

    let installed = install();
    assert!(
        installed.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&installed.stderr)
    );
}
