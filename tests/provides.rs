//! provides 索引与 SQLite 持久化测试。

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use tempfile::TempDir;
use xrpkg::capability::Version;
use xrpkg::deps_map::DependencyMapper;
use xrpkg::ecosystem::RequirementKind as Kind;
use xrpkg::ecosystem::{
    CapabilityKey, ConstraintOp, Ecosystem, PackageId, ProvidedCapability, ProvidedSpec,
    Requirement, RequirementKind, VersionConstraint, VersionKey,
};
use xrpkg::provides::{
    dedup_provides, metadata_provides, missing_needed, normalize_file_path, resolve_requirement,
    scan_elf_needed, scan_elf_provides, FileOwners, ProviderPolicy, ProvidesIndex, ResolveContext,
};
use xrpkg::solver::Package;
use xrpkg::solver::SelectedPackage;
use xrpkg::state::{InstalledFile, LocalDb, PackageInstall};

const ELF: &[u8] = include_bytes!("fixtures/libevil.so");

fn provided(
    ecosystem: Ecosystem,
    kind: RequirementKind,
    name: &str,
    version: Option<&str>,
    path: Option<&str>,
) -> ProvidedCapability {
    ProvidedCapability {
        key: CapabilityKey {
            ecosystem,
            kind,
            name: name.to_string(),
        },
        version: version.map(|raw| VersionKey {
            ecosystem,
            raw: raw.to_string(),
        }),
        provider: PackageId {
            ecosystem,
            name: "provider".to_string(),
        },
        path: path.map(PathBuf::from),
    }
}

fn install(version: &str, provides: Vec<ProvidedCapability>) -> PackageInstall {
    PackageInstall {
        ecosystem: Ecosystem::Deb,
        package: SelectedPackage {
            name: "provider".to_string(),
            version: Version::parse(version).unwrap(),
        },
        version_raw: version.to_string(),
        origin: "deb".to_string(),
        files: vec!["usr/lib/libdep.so".to_string()],
        hooks: Vec::new(),
        provides: Some(provides),
    }
}

#[test]
fn metadata_provides_adds_self_and_soname() {
    let specs = vec![ProvidedSpec {
        kind: RequirementKind::Soname,
        name: "libfoo.so".to_string(),
        version: Some(VersionKey {
            ecosystem: Ecosystem::Any,
            raw: "1".to_string(),
        }),
    }];
    let provides = metadata_provides(Ecosystem::Arch, "foo", "1.0-1", &specs);

    assert_eq!(provides.len(), 2);
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Package
            && entry.key.name == "foo"
            && entry.version.as_ref().unwrap().raw == "1.0-1"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libfoo.so"
            && entry.version.as_ref().unwrap().ecosystem == Ecosystem::Arch));
}

#[test]
fn elf_scan_records_soname_and_skips_symlinks_and_text() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("usr/lib")).unwrap();
    fs::write(root.join("usr/lib/libevil.so"), ELF).unwrap();
    fs::write(root.join("usr/lib/readme.txt"), b"not an ELF\n").unwrap();
    symlink("libevil.so", root.join("usr/lib/libevil.so.1")).unwrap();

    let (provides, warnings) = scan_elf_provides(root, Ecosystem::Deb, "fixture");

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.kind, RequirementKind::Soname);
    assert_eq!(provides[0].key.name, "libevil.so");
    assert_eq!(
        provides[0].path.as_deref(),
        Some(std::path::Path::new("usr/lib/libevil.so"))
    );
}

#[test]
fn elf_needed_and_missing_closure_report_file_path() {
    common::isolate_cache();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("usr/bin")).unwrap();
    fs::write(root.join("usr/bin/app"), ELF).unwrap();

    let mut warnings = Vec::new();
    let needed = scan_elf_needed(root, &mut warnings);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(needed.len(), 1);
    assert_eq!(needed[0].1, vec!["libc.so.6".to_string()]);

    let local = ProvidesIndex::from_capabilities(vec![provided(
        Ecosystem::Deb,
        RequirementKind::Soname,
        "libdep.so",
        Some("1"),
        None,
    )]);
    let installed = ProvidesIndex::default();
    let missing = missing_needed(
        &needed,
        Ecosystem::Deb,
        &local,
        &installed,
        &xrpkg::provides::ProviderPolicy::default(),
    )
    .unwrap();
    assert_eq!(missing.len(), 1);
    assert!(missing[0].contains("libc.so.6"), "{missing:?}");
    assert!(missing[0].contains("usr/bin/app"), "{missing:?}");
}

#[test]
fn dedup_keeps_one_entry_per_capability_and_version() {
    let entries = vec![
        provided(
            Ecosystem::Rpm,
            RequirementKind::Package,
            "foo",
            Some("1.0"),
            None,
        ),
        provided(
            Ecosystem::Rpm,
            RequirementKind::Package,
            "foo",
            Some("1.0"),
            None,
        ),
        provided(
            Ecosystem::Rpm,
            RequirementKind::Package,
            "foo",
            Some("2.0"),
            None,
        ),
    ];
    assert_eq!(dedup_provides(entries).len(), 2);
}

#[test]
fn sqlite_commit_replaces_and_uninstall_removes_provides() {
    let mut db = LocalDb::open(":memory:").unwrap();
    db.commit(&[install(
        "1.0",
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "old-api",
            Some("1.0"),
            None,
        )],
    )])
    .unwrap();
    assert_eq!(db.list_provides().unwrap().len(), 1);

    db.commit(&[install(
        "2.0",
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "new-api",
            Some("2.0"),
            None,
        )],
    )])
    .unwrap();
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.name, "new-api");
    assert_eq!(provides[0].version.as_ref().unwrap().raw, "2.0");

    // 删除不存在的包会失败；事务回滚后已有 provides 必须保留。
    assert!(db
        .remove_package_records(Ecosystem::Deb, "missing")
        .is_err());
    assert_eq!(db.list_provides().unwrap().len(), 1);

    db.remove_package_records(Ecosystem::Deb, "provider")
        .unwrap();
    assert!(db.list_provides().unwrap().is_empty());
}

#[test]
fn failed_commit_restores_package_files_and_provides() {
    let mut db = LocalDb::open(":memory:").unwrap();
    db.commit(&[install(
        "1.0",
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "old-api",
            Some("1.0"),
            None,
        )],
    )])
    .unwrap();

    let mut broken = install(
        "2.0",
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "new-api",
            Some("2.0"),
            None,
        )],
    );
    // 重复文件路径触发 installed_files 主键冲突，使数据库事务失败。
    broken.files = vec![
        "usr/lib/libdep.so".to_string(),
        "usr/lib/libdep.so".to_string(),
    ];
    assert!(db.commit(&[broken]).is_err());

    let installed = db.list_installed().unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].version_raw, "1.0");
    assert_eq!(db.list_files(Ecosystem::Deb, "provider").unwrap().len(), 1);
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.name, "old-api");
}

#[test]
fn commit_without_provides_preserves_rows_and_some_empty_clears_them() {
    let mut db = LocalDb::open(":memory:").unwrap();
    db.commit(&[install(
        "1.0",
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "old-api",
            Some("1.0"),
            None,
        )],
    )])
    .unwrap();

    let mut without = install("2.0", Vec::new());
    without.provides = None;
    db.commit(&[without]).unwrap();
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.name, "old-api");

    let mut explicitly_empty = install("3.0", Vec::new());
    explicitly_empty.provides = Some(Vec::new());
    db.commit(&[explicitly_empty]).unwrap();
    assert!(db.list_provides().unwrap().is_empty());
}

#[test]
fn migrates_nullable_provides_version_to_not_null() {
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
                    installed_at TEXT NOT NULL DEFAULT '',
                    origin TEXT NOT NULL DEFAULT 'native'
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
                INSERT INTO installed_packages (name, version, origin)
                    VALUES ('provider', '1.0', 'deb');
                INSERT INTO installed_provides
                    (package, ecosystem, kind, name, version, path)
                    VALUES ('provider', 'deb', 'virtual', 'no-version', NULL, NULL);
                INSERT INTO installed_provides
                    (package, ecosystem, kind, name, version, path)
                    VALUES ('provider', 'deb', 'virtual', 'no-version', NULL, NULL);
                ",
            )
            .unwrap();
    }

    let db = LocalDb::open(&path).unwrap();
    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.name, "no-version");
    assert!(provides[0].version.is_none());

    let connection = rusqlite::Connection::open(&path).unwrap();
    let mut statement = connection
        .prepare("PRAGMA table_info(installed_provides)")
        .unwrap();
    let columns = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)?))
        })
        .unwrap();
    let mut version_not_null = None;
    for column in columns {
        let (name, not_null) = column.unwrap();
        if name == "version" {
            version_not_null = Some(not_null);
        }
    }
    assert_eq!(version_not_null, Some(1));
    let null_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM installed_provides WHERE version IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(null_count, 0);
}

#[test]
fn repeated_commits_without_version_do_not_duplicate_rows() {
    let mut db = LocalDb::open(":memory:").unwrap();
    let provide = || {
        vec![provided(
            Ecosystem::Deb,
            RequirementKind::Virtual,
            "no-version",
            None,
            None,
        )]
    };
    db.commit(&[install("1.0", provide())]).unwrap();
    db.commit(&[install("2.0", provide())]).unwrap();

    let provides = db.list_provides().unwrap();
    assert_eq!(provides.len(), 1);
    assert!(provides[0].version.is_none());
}

#[test]
fn large_non_elf_file_is_skipped_before_full_read() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("usr/share/fonts")).unwrap();
    fs::create_dir_all(root.join("usr/lib")).unwrap();
    fs::write(
        root.join("usr/share/fonts/big.ttf"),
        vec![0u8; 4 * 1024 * 1024],
    )
    .unwrap();
    fs::write(root.join("usr/lib/libevil.so"), ELF).unwrap();

    let (provides, warnings) = scan_elf_provides(root, Ecosystem::Arch, "font-package");

    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(provides.len(), 1);
    assert_eq!(provides[0].key.name, "libevil.so");
}

#[test]
fn short_files_are_silently_skipped() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::write(root.join("tiny"), b"abc").unwrap();

    let (provides, warnings) = scan_elf_provides(root, Ecosystem::Deb, "tiny-package");

    assert!(provides.is_empty());
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
fn native_baseline_satisfies_cross_ecosystem_soname_by_default() {
    let native = ProvidesIndex::from_capabilities(vec![provided(
        Ecosystem::Native,
        Kind::Soname,
        "libc.so.6",
        Some("6"),
        Some("usr/lib/libc.so.6"),
    )]);
    let deb_requirement = Requirement::new(Ecosystem::Deb, Kind::Soname, "libc.so.6", None);

    assert!(native.find(&deb_requirement).unwrap().is_none());
    assert!(native
        .find_with_policy(&deb_requirement, &ProviderPolicy::default())
        .unwrap()
        .is_some());

    let rpm_provider = ProvidesIndex::from_capabilities(vec![provided(
        Ecosystem::Rpm,
        Kind::Soname,
        "libdep.so",
        Some("1"),
        None,
    )]);
    let deb_requirement = Requirement::new(Ecosystem::Deb, Kind::Soname, "libdep.so", None);
    assert!(rpm_provider
        .find_with_policy(&deb_requirement, &ProviderPolicy::default())
        .unwrap()
        .is_none());
    let permissive = ProviderPolicy {
        native_baseline: true,
        cross_ecosystem_soname: true,
        cross_ecosystem_files: false,
    };
    assert!(rpm_provider
        .find_with_policy(&deb_requirement, &permissive)
        .unwrap()
        .is_some());

    // native_baseline 不放开包名/虚拟能力。
    let native_package = ProvidesIndex::from_capabilities(vec![provided(
        Ecosystem::Native,
        Kind::Package,
        "glibc",
        Some("2.44"),
        None,
    )]);
    let deb_package = Requirement::new(Ecosystem::Deb, Kind::Package, "glibc", None);
    assert!(native_package
        .find_with_policy(&deb_package, &ProviderPolicy::default())
        .unwrap()
        .is_none());
}

#[test]
fn backfills_installed_provides_once_from_installed_files() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("usr/lib")).unwrap();
    fs::write(root.join("usr/lib/libevil.so"), ELF).unwrap();
    fs::write(root.join("usr/lib/libarch.so"), ELF).unwrap();

    let mut db = LocalDb::open(":memory:").unwrap();
    db.commit(&[
        PackageInstall {
            ecosystem: Ecosystem::Native,
            package: SelectedPackage {
                name: "glibc".to_string(),
                version: Version::parse("2.44").unwrap(),
            },
            version_raw: "2.44".to_string(),
            origin: "native".to_string(),
            files: vec!["usr/lib/libevil.so".to_string()],
            hooks: Vec::new(),
            provides: None,
        },
        PackageInstall {
            ecosystem: Ecosystem::Arch,
            package: SelectedPackage {
                name: "arch-lib".to_string(),
                version: Version::parse("1.0").unwrap(),
            },
            version_raw: "1.0".to_string(),
            origin: "arch".to_string(),
            files: vec!["usr/lib/libarch.so".to_string()],
            hooks: Vec::new(),
            provides: None,
        },
    ])
    .unwrap();

    xrpkg::provides::backfill_installed_provides(&mut db, root).unwrap();
    let provides = db.list_provides().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Native
            && entry.key.kind == RequirementKind::Package
            && entry.key.name == "glibc"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Native
            && entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libevil.so"
            && entry.path.as_deref() == Some(Path::new("usr/lib/libevil.so"))));
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Arch
            && entry.key.kind == RequirementKind::Package
            && entry.key.name == "arch-lib"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.ecosystem == Ecosystem::Arch
            && entry.key.kind == RequirementKind::Soname
            && entry.path.as_deref() == Some(Path::new("usr/lib/libarch.so"))));
    let count = provides.len();

    xrpkg::provides::backfill_installed_provides(&mut db, root).unwrap();
    assert_eq!(db.list_provides().unwrap().len(), count);
}

#[test]
fn alias_constraints_are_intersected_for_same_direction() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        r#"
[deb.aliases]
"libssl3" = "any:openssl >= 3.0"
"foo" = "any:bar >= 2.0"
"mixed" = "any:bar < 2.0"
"#,
    )
    .unwrap();
    let mapper = DependencyMapper::load_or_create(&path).unwrap();

    let requirement = |name: &str, op: ConstraintOp, raw: &str| {
        Requirement::new(
            Ecosystem::Deb,
            RequirementKind::Package,
            name,
            Some(VersionConstraint {
                op,
                raw: raw.to_string(),
            }),
        )
    };
    let context = |openssl: &'static str| ResolveContext {
        installed_provides: Box::leak(Box::new(ProvidesIndex::default())),
        local_provides: Box::leak(Box::new(ProvidesIndex::default())),
        repository_provides: Box::leak(Box::new(ProvidesIndex::default())),
        file_owners: Box::leak(Box::new(FileOwners::default())),
        installed_packages: &[],
        candidates: Box::leak(Box::new(vec![Package::new(
            "openssl",
            Version::parse(openssl).unwrap(),
            Vec::new(),
        )])),
        aliases: mapper.aliases(),
        policy: ProviderPolicy::default(),
    };

    let libssl = requirement("libssl3", ConstraintOp::GreaterOrEqual, "3.2");
    assert!(resolve_requirement(&context("3.1"), &libssl).is_err());
    assert!(resolve_requirement(&context("3.3"), &libssl).is_ok());

    let equal = requirement("foo", ConstraintOp::Equal, "1.0");
    let error = resolve_requirement(&context("3.3"), &equal).unwrap_err();
    assert!(error.contains("求交失败"), "{error}");

    let mixed = requirement("mixed", ConstraintOp::GreaterOrEqual, "1.0");
    let error = resolve_requirement(&context("3.3"), &mixed).unwrap_err();
    assert!(error.contains("混合方向"), "{error}");
}

#[test]
fn repository_provides_skips_a_broken_entry_and_keeps_others() {
    use xrpkg::repo::RepoPackage;

    let entries = vec![
        RepoPackage {
            name: "broken".to_string(),
            version: "1.0-1".to_string(),
            requires: vec![],
            depends_raw: Some(vec![]),
            provides: Some(vec!["=broken".to_string()]),
            filename: "broken.pkg.tar.zst".to_string(),
            sha256: "0".repeat(64),
            origin: Some("arch".to_string()),
        },
        RepoPackage {
            name: "good".to_string(),
            version: "1.0-1".to_string(),
            requires: vec![],
            depends_raw: Some(vec![]),
            provides: Some(vec!["libgood.so=1-64".to_string()]),
            filename: "good.pkg.tar.zst".to_string(),
            sha256: "0".repeat(64),
            origin: Some("arch".to_string()),
        },
    ];

    let index = xrpkg::provides::repository_provides(&entries).unwrap();
    let requirement = Requirement::new(Ecosystem::Arch, Kind::Soname, "libgood.so", None);
    assert!(index.find(&requirement).unwrap().is_some());
    let broken = Requirement::new(Ecosystem::Arch, Kind::Package, "broken", None);
    assert!(index.find(&broken).unwrap().is_none());
}

fn file_requirement(ecosystem: Ecosystem, name: &str) -> Requirement {
    Requirement::new(ecosystem, RequirementKind::FilePath, name, None)
}

fn installed_file(ecosystem: Ecosystem, package: &str, path: &str) -> InstalledFile {
    InstalledFile {
        ecosystem,
        package: package.to_string(),
        path: path.to_string(),
    }
}

#[test]
fn file_paths_are_normalized_and_reject_parent_components() {
    assert_eq!(normalize_file_path("/bin/sh").unwrap(), "bin/sh");
    assert_eq!(normalize_file_path("bin/sh").unwrap(), "bin/sh");
    assert_eq!(normalize_file_path("//bin//sh").unwrap(), "bin/sh");
    assert_eq!(normalize_file_path("./bin/sh").unwrap(), "bin/sh");
    let error = normalize_file_path("../bin/sh").unwrap_err();
    assert!(error.contains(".."), "{error}");
    assert!(normalize_file_path("/").is_err());
}

#[test]
fn file_owners_match_by_identity_and_policy() {
    let owners = FileOwners::from_installed(vec![
        installed_file(Ecosystem::Native, "bash", "bin/sh"),
        installed_file(Ecosystem::Arch, "bash", "bin/sh"),
        installed_file(Ecosystem::Deb, "dash", "bin/sh"),
    ]);
    let requirement = file_requirement(Ecosystem::Rpm, "/bin/sh");
    assert_eq!(
        owners.find(&requirement, &ProviderPolicy::default()),
        Some((Ecosystem::Native, "bash".to_string()))
    );
    assert_eq!(
        owners.find(
            &file_requirement(Ecosystem::Deb, "//bin//sh"),
            &ProviderPolicy::default()
        ),
        Some((Ecosystem::Deb, "dash".to_string()))
    );
    assert_eq!(
        owners.find(
            &file_requirement(Ecosystem::Arch, "bin/sh"),
            &ProviderPolicy::default()
        ),
        Some((Ecosystem::Arch, "bash".to_string()))
    );

    let arch_only =
        FileOwners::from_installed(vec![installed_file(Ecosystem::Arch, "bash", "bin/sh")]);
    assert!(arch_only
        .find(&requirement, &ProviderPolicy::default())
        .is_none());
    assert_eq!(
        arch_only.find_any(&requirement),
        Some((Ecosystem::Arch, "bash".to_string()))
    );
    let permissive = ProviderPolicy {
        cross_ecosystem_files: true,
        ..ProviderPolicy::default()
    };
    assert_eq!(
        arch_only.find(&requirement, &permissive),
        Some((Ecosystem::Arch, "bash".to_string()))
    );
}

#[test]
fn strict_policy_disables_native_baseline_for_files_and_sonames() {
    let owners =
        FileOwners::from_installed(vec![installed_file(Ecosystem::Native, "bash", "bin/sh")]);
    let requirement = file_requirement(Ecosystem::Rpm, "/bin/sh");
    assert!(owners
        .find(&requirement, &ProviderPolicy::strict())
        .is_none());
    assert!(owners
        .find(&requirement, &ProviderPolicy::default())
        .is_some());

    let native = ProvidesIndex::from_capabilities(vec![provided(
        Ecosystem::Native,
        Kind::Soname,
        "libc.so.6",
        Some("6"),
        Some("usr/lib/libc.so.6"),
    )]);
    let deb = Requirement::new(Ecosystem::Deb, Kind::Soname, "libc.so.6", None);
    assert!(native
        .find_with_policy(&deb, &ProviderPolicy::strict())
        .unwrap()
        .is_none());
    assert!(native
        .find_with_policy(&deb, &ProviderPolicy::default())
        .unwrap()
        .is_some());
}

#[test]
fn file_owner_follows_symlink_target_inside_rootfs() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("bin/dash"), b"#!/bin/sh\n").unwrap();
    symlink("dash", root.join("bin/sh")).unwrap();

    let owners =
        FileOwners::from_installed(vec![installed_file(Ecosystem::Native, "bash", "bin/dash")])
            .with_rootfs(root);
    let requirement = file_requirement(Ecosystem::Rpm, "/bin/sh");
    assert_eq!(
        owners.find(&requirement, &ProviderPolicy::default()),
        Some((Ecosystem::Native, "bash".to_string()))
    );
}

#[test]
fn backfills_twenty_packages_using_single_provides_snapshot() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("usr/lib")).unwrap();

    let mut installs = Vec::new();
    for index in 0..20 {
        let name = format!("pkg{index:02}");
        let file = format!("usr/lib/{name}.so");
        fs::write(root.join(&file), ELF).unwrap();
        installs.push(PackageInstall {
            ecosystem: Ecosystem::Native,
            package: SelectedPackage {
                name: name.clone(),
                version: Version::parse("1.0").unwrap(),
            },
            version_raw: "1.0".to_string(),
            origin: "native".to_string(),
            files: vec![file],
            hooks: Vec::new(),
            provides: Some(vec![ProvidedCapability {
                key: CapabilityKey {
                    ecosystem: Ecosystem::Native,
                    kind: RequirementKind::Virtual,
                    name: format!("virtual{index:02}"),
                },
                version: None,
                provider: PackageId {
                    ecosystem: Ecosystem::Native,
                    name: name.clone(),
                },
                path: None,
            }]),
        });
    }

    let mut db = LocalDb::open(":memory:").unwrap();
    db.commit(&installs).unwrap();
    xrpkg::provides::backfill_installed_provides(&mut db, root).unwrap();

    let grouped = xrpkg::provides::group_provides_by_package(db.list_provides().unwrap());
    assert_eq!(grouped.len(), 20);
    for index in 0..20 {
        let name = format!("pkg{index:02}");
        let entries = grouped
            .get(&(Ecosystem::Native, name.clone()))
            .unwrap_or_else(|| panic!("缺少 {name} 的分组"));
        assert!(entries
            .iter()
            .any(|entry| entry.key.kind == RequirementKind::Virtual
                && entry.key.name == format!("virtual{index:02}")));
        assert!(entries
            .iter()
            .any(|entry| entry.key.kind == RequirementKind::Package && entry.key.name == name));
        assert!(entries.iter().any(
            |entry| entry.key.kind == RequirementKind::Soname && entry.key.name == "libevil.so"
        ));
    }

    let total = db.list_provides().unwrap().len();
    xrpkg::provides::backfill_installed_provides(&mut db, root).unwrap();
    assert_eq!(db.list_provides().unwrap().len(), total);
}
