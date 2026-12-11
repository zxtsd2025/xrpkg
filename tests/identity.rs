//! (ecosystem, name) 身份迁移、同名共存和 remove 歧义测试。

mod common;

use std::fs;
use std::process::Command;

use tempfile::TempDir;
use xrpkg::capability::Version;
use xrpkg::ecosystem::{
    CapabilityKey, Ecosystem, PackageId, ProvidedCapability, RequirementKind, VersionKey,
};
use xrpkg::solver::SelectedPackage;
use xrpkg::state::{LocalDb, PackageInstall};

fn install(ecosystem: Ecosystem, name: &str, files: &[&str]) -> PackageInstall {
    PackageInstall {
        ecosystem,
        package: SelectedPackage {
            name: name.to_string(),
            version: Version::parse("1.0").unwrap(),
        },
        version_raw: "1.0".to_string(),
        origin: ecosystem.as_str().to_string(),
        files: files.iter().map(|file| file.to_string()).collect(),
        hooks: Vec::new(),
        provides: None,
    }
}

fn old_database(path: &std::path::Path) {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute_batch(
            "
            CREATE TABLE installed_packages (
                name TEXT PRIMARY KEY NOT NULL,
                version TEXT NOT NULL,
                version_raw TEXT NOT NULL,
                origin TEXT NOT NULL,
                installed_at TEXT NOT NULL DEFAULT 'old'
            );
            CREATE TABLE installed_files (
                package_name TEXT NOT NULL,
                file_path TEXT NOT NULL,
                PRIMARY KEY (package_name, file_path)
            );
            CREATE TABLE installed_hooks (
                package_name TEXT NOT NULL,
                phase TEXT NOT NULL,
                script BLOB NOT NULL,
                PRIMARY KEY (package_name, phase)
            );
            CREATE TABLE installed_provides (
                package TEXT NOT NULL,
                ecosystem TEXT NOT NULL,
                kind TEXT NOT NULL,
                name TEXT NOT NULL,
                version TEXT,
                path TEXT,
                PRIMARY KEY (package, ecosystem, kind, name, version)
            );
            INSERT INTO installed_packages (name, version, version_raw, origin)
                VALUES ('legacy-native', '1.0', '1.0', 'native');
            INSERT INTO installed_packages (name, version, version_raw, origin)
                VALUES ('legacy-arch', '1.0', '1.0', 'arch');
            INSERT INTO installed_files VALUES ('legacy-native', 'usr/lib/libnative.so');
            INSERT INTO installed_files VALUES ('legacy-arch', 'usr/lib/libarch.so');
            INSERT INTO installed_hooks VALUES ('legacy-native', 'post_install', x'6869');
            INSERT INTO installed_hooks VALUES ('legacy-arch', 'post_install', x'6869');
            INSERT INTO installed_provides
                VALUES ('legacy-native', 'native', 'package', 'legacy-native', '1.0', NULL);
            INSERT INTO installed_provides
                VALUES ('legacy-arch', 'arch', 'package', 'legacy-arch', '1.0', NULL);
            ",
        )
        .unwrap();
}

#[test]
fn migrates_old_single_key_database_and_keeps_counts() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("old.db");
    old_database(&path);

    let db = LocalDb::open(&path).unwrap();
    let installed = db.list_installed().unwrap();
    assert_eq!(installed.len(), 2);
    assert!(installed
        .iter()
        .any(|package| package.ecosystem == Ecosystem::Native && package.name == "legacy-native"));
    assert!(installed
        .iter()
        .any(|package| package.ecosystem == Ecosystem::Arch && package.name == "legacy-arch"));
    assert_eq!(
        db.list_files(Ecosystem::Native, "legacy-native").unwrap(),
        ["usr/lib/libnative.so"]
    );
    assert_eq!(
        db.list_files(Ecosystem::Arch, "legacy-arch").unwrap(),
        ["usr/lib/libarch.so"]
    );
    assert_eq!(
        db.list_hooks(Ecosystem::Native, "legacy-native")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.list_hooks(Ecosystem::Arch, "legacy-arch").unwrap().len(),
        1
    );
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 2);
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        let violations: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(violations, 0);
    }
    assert!(provides.iter().any(|entry| entry.provider
        == (PackageId {
            ecosystem: Ecosystem::Native,
            name: "legacy-native".to_string()
        })));

    // 迁移后同名不同生态可以共存。
    let mut db = db;
    db.commit(&[
        install(Ecosystem::Native, "shared", &["usr/bin/native-shared"]),
        install(Ecosystem::Arch, "shared", &["usr/bin/arch-shared"]),
    ])
    .unwrap();
    let installed = db.list_installed().unwrap();
    assert_eq!(
        installed
            .iter()
            .filter(|package| package.name == "shared")
            .count(),
        2
    );
    assert_eq!(
        db.list_files(Ecosystem::Native, "shared").unwrap(),
        ["usr/bin/native-shared"]
    );
    assert_eq!(
        db.list_files(Ecosystem::Arch, "shared").unwrap(),
        ["usr/bin/arch-shared"]
    );

    db.remove_package_records(Ecosystem::Native, "shared")
        .unwrap();
    assert!(db.package_exists(Ecosystem::Arch, "shared").unwrap());
    assert!(!db.package_exists(Ecosystem::Native, "shared").unwrap());
}

#[test]
fn remove_requires_origin_when_name_exists_in_multiple_ecosystems() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let db_path = temp.path().join("local.db");
    let rootfs = temp.path().join("rootfs");
    fs::create_dir_all(rootfs.join("usr/bin")).unwrap();
    fs::write(rootfs.join("usr/bin/native-shared"), b"native").unwrap();
    fs::write(rootfs.join("usr/bin/arch-shared"), b"arch").unwrap();

    let mut db = LocalDb::open(&db_path).unwrap();
    db.commit(&[
        install(Ecosystem::Native, "shared", &["usr/bin/native-shared"]),
        install(Ecosystem::Arch, "shared", &["usr/bin/arch-shared"]),
    ])
    .unwrap();

    let list = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["list", "--db"])
        .arg(&db_path)
        .output()
        .unwrap();
    assert!(list.status.success());
    let list_stdout = String::from_utf8_lossy(&list.stdout);
    assert!(
        list_stdout.contains("native") && list_stdout.contains("arch"),
        "{list_stdout}"
    );

    let ambiguous = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["remove", "shared", "--db"])
        .arg(&db_path)
        .arg("--root")
        .arg(&rootfs)
        .output()
        .unwrap();
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(stderr.contains("多个生态"), "{stderr}");
    assert!(stderr.contains("--origin"), "{stderr}");

    let removed = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["remove", "shared", "--origin", "native", "--db"])
        .arg(&db_path)
        .arg("--root")
        .arg(&rootfs)
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&removed.stderr)
    );
    let db = LocalDb::open(&db_path).unwrap();
    assert!(db.package_exists(Ecosystem::Arch, "shared").unwrap());
    assert!(!db.package_exists(Ecosystem::Native, "shared").unwrap());
}

#[test]
fn provides_keep_provider_ecosystem_after_migration() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("old.db");
    old_database(&path);
    let mut db = LocalDb::open(&path).unwrap();
    db.replace_package_provides(
        Ecosystem::Arch,
        "legacy-arch",
        &[ProvidedCapability {
            key: CapabilityKey {
                ecosystem: Ecosystem::Arch,
                kind: RequirementKind::Soname,
                name: "libarch.so".to_string(),
            },
            version: Some(VersionKey {
                ecosystem: Ecosystem::Arch,
                raw: "1".to_string(),
            }),
            provider: PackageId {
                ecosystem: Ecosystem::Arch,
                name: "legacy-arch".to_string(),
            },
            path: Some("usr/lib/libarch.so".into()),
        }],
    )
    .unwrap();
    let provides = db.list_provides().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Arch && entry.key.name == "libarch.so"));
}

#[test]
fn unknown_origin_aborts_migration_and_keeps_old_database() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("old.db");
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "
                CREATE TABLE installed_packages (
                    name TEXT PRIMARY KEY NOT NULL,
                    version TEXT NOT NULL,
                    origin TEXT NOT NULL,
                    installed_at TEXT NOT NULL DEFAULT 'old'
                );
                CREATE TABLE installed_files (
                    package_name TEXT NOT NULL,
                    file_path TEXT NOT NULL,
                    PRIMARY KEY (package_name, file_path)
                );
                CREATE TABLE installed_hooks (
                    package_name TEXT NOT NULL,
                    phase TEXT NOT NULL,
                    script BLOB NOT NULL,
                    PRIMARY KEY (package_name, phase)
                );
                CREATE TABLE installed_provides (
                    package TEXT NOT NULL,
                    ecosystem TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    name TEXT NOT NULL,
                    version TEXT,
                    path TEXT
                );
                INSERT INTO installed_packages (name, version, origin)
                    VALUES ('alien', '1.0', 'gentoo');
                ",
            )
            .unwrap();
    }

    let error = match LocalDb::open(&path) {
        Ok(_) => panic!("未知 origin 不应迁移成功"),
        Err(error) => error,
    };
    assert!(error.contains("未知 origin"), "{error}");

    let connection = rusqlite::Connection::open(&path).unwrap();
    let count: i64 = connection
        .query_row("SELECT COUNT(*) FROM installed_packages", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn migration_drops_orphan_provides_with_warning() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("old.db");
    old_database(&path);
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "INSERT INTO installed_provides
                    (package, ecosystem, kind, name, version, path)
                 VALUES ('ghost', 'native', 'package', 'ghost', '1.0', NULL);
                 INSERT INTO installed_provides
                    (package, ecosystem, kind, name, version, path)
                 VALUES ('legacy-native', 'arch', 'package', 'legacy-native', '1.0', NULL);",
            )
            .unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_xrpkg"))
        .args(["list", "--db"])
        .arg(&path)
        .env("XRPKG_ASCII", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("orphan") || stderr.contains("孤儿"),
        "迁移孤儿应给出 warning: {stderr}"
    );
    assert!(stderr.contains('2'), "应统计两条孤儿: {stderr}");

    let db = LocalDb::open(&path).unwrap();
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 2);
    assert!(!provides.iter().any(|entry| entry.provider.name == "ghost"));

    let connection = rusqlite::Connection::open(&path).unwrap();
    let violations: i64 = connection
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(violations, 0);
}
