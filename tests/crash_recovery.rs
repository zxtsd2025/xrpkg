//! CLI 级事务崩溃注入测试。
//!
//! 故障点只在 debug 构建启用；release 构建中 `test_crash_point` 是空操作。

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use tar::{Builder, Header};
use tempfile::TempDir;
use xrpkg::state::LocalDb;

fn build_xpkg(path: &Path, version: &str, content: &[u8]) {
    let metadata = format!("name = \"local-hello\"\nversion = \"{version}\"\nrequires = []\n");
    let mut builder = Builder::new(Vec::new());
    let mut header = Header::new_gnu();
    header.set_size(metadata.len() as u64);
    header.set_mode(0o644);
    builder
        .append_data(&mut header, "metadata.toml", metadata.as_bytes())
        .unwrap();

    let mut header = Header::new_gnu();
    header.set_size(content.len() as u64);
    header.set_mode(0o755);
    builder
        .append_data(&mut header, "files/usr/bin/local-hello", content)
        .unwrap();

    let tar = builder.into_inner().unwrap();
    let file = fs::File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap();
}

fn install(archive: &Path, rootfs: &Path, database: &Path, crash: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xrpkg"));
    command
        .args([
            "install",
            archive.to_str().unwrap(),
            "--root",
            rootfs.to_str().unwrap(),
            "--db",
            database.to_str().unwrap(),
            "--no-hooks",
        ])
        .env("XRPKG_ASCII", "1")
        .env("NO_COLOR", "1");
    if let Some(point) = crash {
        command.env("XRPKG_TEST_CRASH_POINT", point);
    }
    command.output().unwrap()
}

fn transaction_dirs(rootfs: &Path) -> Vec<std::path::PathBuf> {
    let txn_root = rootfs.join(".xrpkg-txn");
    match fs::read_dir(&txn_root) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn crash_after_publish_before_db_commit_rolls_back_on_recovery() {
    let temp = TempDir::new().unwrap();
    eprintln!("crash recovery diagnostics: {}", temp.path().display());
    let old = temp.path().join("old.xpkg");
    let new = temp.path().join("new.xpkg");
    build_xpkg(&old, "1.0", b"#!/bin/sh\necho old\n");
    build_xpkg(&new, "2.0", b"#!/bin/sh\necho new\n");
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let first = install(&old, &rootfs, &database, None);
    assert!(
        first.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&first.stderr)
    );

    let crashed = install(
        &new,
        &rootfs,
        &database,
        Some("after_publish_before_db_commit"),
    );
    assert!(!crashed.status.success(), "崩溃注入应中止进程");
    assert!(
        !transaction_dirs(&rootfs).is_empty(),
        "崩溃后应保留事务日志"
    );
    {
        let db = LocalDb::open(&database).unwrap();
        let installed = db.list_installed().unwrap();
        assert_eq!(installed.len(), 1);
        assert_eq!(installed[0].version_raw, "1.0", "DB 不应提交新版本");
    }
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho new\n",
        "发布后的新文件此时已在目标上"
    );

    let db = LocalDb::open(&database).unwrap();
    xrpkg::transaction::recover(&rootfs, Some(&db)).unwrap();
    assert!(transaction_dirs(&rootfs).is_empty(), "恢复后事务日志应清理");
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho old\n",
        "恢复应还原旧文件"
    );
    assert_eq!(
        db.list_installed().unwrap()[0].version_raw,
        "1.0",
        "恢复后 DB 仍为旧版本"
    );
    drop(db);

    let retried = install(&new, &rootfs, &database, None);
    assert!(
        retried.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&retried.stderr)
    );
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho new\n"
    );
    assert_eq!(
        LocalDb::open(&database).unwrap().list_installed().unwrap()[0].version_raw,
        "2.0"
    );
}

#[test]
fn crash_after_db_commit_keeps_files_and_cleans_journal_on_recovery() {
    let temp = TempDir::new().unwrap();
    eprintln!("crash recovery diagnostics: {}", temp.path().display());
    let archive = temp.path().join("local-hello-1.0.xpkg");
    build_xpkg(&archive, "1.0", b"#!/bin/sh\necho committed\n");
    let rootfs = temp.path().join("rootfs");
    let database = temp.path().join("local.db");

    let crashed = install(
        &archive,
        &rootfs,
        &database,
        Some("after_db_commit_before_journal_cleanup"),
    );
    assert!(!crashed.status.success(), "崩溃注入应中止进程");
    assert!(
        !transaction_dirs(&rootfs).is_empty(),
        "崩溃后应保留事务日志"
    );

    let db = LocalDb::open(&database).unwrap();
    assert_eq!(db.list_installed().unwrap()[0].version_raw, "1.0");
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho committed\n"
    );

    xrpkg::transaction::recover(&rootfs, Some(&db)).unwrap();
    assert!(
        transaction_dirs(&rootfs).is_empty(),
        "DB 已提交时恢复只清理日志"
    );
    assert_eq!(
        fs::read(rootfs.join("usr/bin/local-hello")).unwrap(),
        b"#!/bin/sh\necho committed\n",
        "DB 已提交时不应回滚文件"
    );
    assert_eq!(db.list_installed().unwrap()[0].version_raw, "1.0");
}
