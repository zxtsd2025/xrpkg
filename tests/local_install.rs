//! CLI 端到端：`xrpkg install ./local.xpkg`。

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use tar::{Builder, Header};
use tempfile::TempDir;
use xrpkg::ecosystem::{Ecosystem, RequirementKind};
use xrpkg::state::LocalDb;

fn build_local_xpkg(path: &Path) {
    let metadata = "name = \"local-hello\"\nversion = \"1.0\"\nrequires = []\n";
    let mut builder = Builder::new(Vec::new());
    let mut header = Header::new_gnu();
    header.set_size(metadata.len() as u64);
    header.set_mode(0o644);
    builder
        .append_data(&mut header, "metadata.toml", metadata.as_bytes())
        .unwrap();

    let mut header = Header::new_gnu();
    header.set_size(18);
    header.set_mode(0o755);
    builder
        .append_data(
            &mut header,
            "files/usr/bin/local-hello",
            &b"#!/bin/sh\necho hi\n"[..],
        )
        .unwrap();

    let tar = builder.into_inner().unwrap();
    let file = fs::File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap();
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(args)
        .env("XRPKG_ASCII", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

#[test]
fn installs_a_local_xpkg_and_is_idempotent() {
    let temp = TempDir::new().unwrap();
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_local_xpkg(&archive);
    let rootfs = temp.path().join("rootfs");
    let db_path = temp.path().join("local.db");

    let output = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho hi\n"
    );

    let db = LocalDb::open(&db_path).unwrap();
    let installed = db.list_installed().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].name, "local-hello");
    assert_eq!(installed[0].origin, "native");
    assert_eq!(
        db.list_files(Ecosystem::Native, "local-hello").unwrap(),
        ["usr/bin/local-hello"]
    );
    assert!(db
        .list_provides()
        .unwrap()
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Native
            && entry.key.kind == RequirementKind::Package
            && entry.key.name == "local-hello"));

    let output = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);
    assert!(output.status.success());
    assert_eq!(
        LocalDb::open(&db_path)
            .unwrap()
            .list_installed()
            .unwrap()
            .len(),
        1
    );
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[test]
fn refuses_root_slash_and_does_not_create_database() {
    let temp = TempDir::new().unwrap();
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_local_xpkg(&archive);
    let db_path = temp.path().join("local.db");

    let output = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        "/",
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("host root") || stderr.contains("宿主根目录"),
        "{stderr}"
    );
    assert!(
        stderr.contains("mount") || stderr.contains("挂载点"),
        "{stderr}"
    );
    assert!(!db_path.exists(), "拒绝 --root / 时不应创建数据库");
}

#[test]
fn read_only_rootfs_fails_before_commit_and_can_retry_after_chmod() {
    if is_root() {
        eprintln!("skip: 当前为 root，chmod 0555 无法模拟只读；需要 mount namespace");
        return;
    }
    let temp = TempDir::new().unwrap();
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_local_xpkg(&archive);
    let rootfs = temp.path().join("rootfs");
    let db_path = temp.path().join("local.db");
    fs::create_dir_all(&rootfs).unwrap();
    fs::set_permissions(&rootfs, fs::Permissions::from_mode(0o555)).unwrap();

    let output = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(rootfs.to_str().unwrap()), "{stderr}");
    assert!(
        stderr.contains("Permission denied") || stderr.contains("只读") || stderr.contains("权限"),
        "{stderr}"
    );
    {
        let db = LocalDb::open(&db_path).unwrap();
        assert!(
            db.list_installed().unwrap().is_empty(),
            "失败时 DB 不得提交"
        );
    }
    assert!(!rootfs.join("usr/bin/local-hello").exists());

    fs::set_permissions(&rootfs, fs::Permissions::from_mode(0o755)).unwrap();
    let retried = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);
    assert!(
        retried.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&retried.stderr)
    );
    assert_eq!(
        LocalDb::open(&db_path)
            .unwrap()
            .list_installed()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn read_only_target_directory_rolls_back_published_files() {
    if is_root() {
        eprintln!("skip: 当前为 root，chmod 0555 无法模拟只读；需要 mount namespace");
        return;
    }
    let temp = TempDir::new().unwrap();
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_local_xpkg(&archive);
    let rootfs = temp.path().join("rootfs");
    let db_path = temp.path().join("local.db");
    let bin = rootfs.join("usr/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::write(bin.join("local-hello"), b"#!/bin/sh\necho old\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o555)).unwrap();

    let output = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(rootfs.to_str().unwrap()), "{stderr}");
    assert!(
        stderr.contains("Permission denied") || stderr.contains("只读") || stderr.contains("权限"),
        "{stderr}"
    );
    assert_eq!(
        fs::read(bin.join("local-hello")).unwrap(),
        b"#!/bin/sh\necho old\n",
        "回滚后旧文件应保持不变"
    );
    {
        let db = LocalDb::open(&db_path).unwrap();
        assert!(
            db.list_installed().unwrap().is_empty(),
            "失败时 DB 不得提交"
        );
    }
    for entry in fs::read_dir(&rootfs).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().starts_with(".xrpkg-"),
            "残留事务/临时文件: {name:?}"
        );
    }

    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let retried = run(&[
        "install",
        archive.to_str().unwrap(),
        "--root",
        rootfs.to_str().unwrap(),
        "--db",
        db_path.to_str().unwrap(),
        "--no-hooks",
    ]);
    assert!(
        retried.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&retried.stderr)
    );
    assert_eq!(
        fs::read(bin.join("local-hello")).unwrap(),
        b"#!/bin/sh\necho hi\n"
    );
    assert_eq!(
        LocalDb::open(&db_path)
            .unwrap()
            .list_installed()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn refuses_canonicalized_root_aliases_without_database() {
    let temp = TempDir::new().unwrap();
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_local_xpkg(&archive);

    for (index, root) in ["/./", "//"].into_iter().enumerate() {
        let db_path = temp.path().join(format!("local-{index}.db"));
        let output = run(&[
            "install",
            archive.to_str().unwrap(),
            "--root",
            root,
            "--db",
            db_path.to_str().unwrap(),
            "--no-hooks",
        ]);

        assert!(!output.status.success(), "--root {root} 应失败");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("host root") || stderr.contains("宿主根目录"),
            "--root {root}: {stderr}"
        );
        assert!(
            stderr.contains("mount") || stderr.contains("挂载点"),
            "--root {root}: {stderr}"
        );
        assert!(!db_path.exists(), "--root {root} 不应创建数据库");
    }
}
