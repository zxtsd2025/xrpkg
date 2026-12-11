//! Debian/RPM/Arch 三套版本语义与别名约束求交测试。

mod common;

use std::cmp::Ordering;
use std::fs;

use tempfile::TempDir;
use xrpkg::capability::Version;
use xrpkg::deps_map::DependencyMapper;
use xrpkg::ecosystem::{
    compare_versions, ConstraintOp, Ecosystem, PackageId, ProvidedCapability, Requirement,
    RequirementKind, VersionConstraint, VersionKey,
};
use xrpkg::provides::{
    resolve_requirement, FileOwners, ProviderPolicy, ProvidesIndex, ResolveContext,
};
use xrpkg::solver::Package;

fn compare(ecosystem: Ecosystem, left: &str, right: &str) -> Ordering {
    compare_versions(ecosystem, RequirementKind::Package, left, right).unwrap()
}

fn provided(
    ecosystem: Ecosystem,
    kind: RequirementKind,
    name: &str,
    version: &str,
) -> ProvidedCapability {
    ProvidedCapability {
        key: xrpkg::ecosystem::CapabilityKey {
            ecosystem,
            kind,
            name: name.to_string(),
        },
        version: Some(VersionKey {
            ecosystem,
            raw: version.to_string(),
        }),
        provider: PackageId {
            ecosystem,
            name: name.to_string(),
        },
        path: None,
    }
}

fn matches(
    ecosystem: Ecosystem,
    op: ConstraintOp,
    constraint: &str,
    provided_version: &str,
) -> bool {
    VersionConstraint {
        op,
        raw: constraint.to_string(),
    }
    .matches(&provided(
        ecosystem,
        RequirementKind::Package,
        "candidate",
        provided_version,
    ))
    .unwrap()
}

#[test]
fn debian_versions_follow_dpkg_semantics() {
    for (left, right, expected) in [
        ("1.0~rc1", "1.0", Ordering::Less),
        ("1.0~~", "1.0~", Ordering::Less),
        ("1.0-1~bpo", "1.0-1", Ordering::Less),
        ("1:1.0", "2.0", Ordering::Greater),
        ("1.0+dfsg1", "1.0", Ordering::Greater),
        ("1.0a", "1.0b", Ordering::Less),
        ("1.0", "1.0-1", Ordering::Less),
        ("1.0-1", "1.0-2", Ordering::Less),
        ("1.0-01", "1.0-1", Ordering::Equal),
    ] {
        let actual = compare(Ecosystem::Deb, left, right);
        assert_eq!(actual, expected, "Debian {left} vs {right}");
    }
    assert_eq!(compare(Ecosystem::Deb, "1.0", "1.0.0"), Ordering::Less);
}

#[test]
fn rpm_versions_follow_rpmvercmp_semantics() {
    for (left, right, expected) in [
        ("1.0~rc1", "1.0", Ordering::Less),
        ("1.0^git1", "1.0", Ordering::Greater),
        ("1.0^git1", "1.0a", Ordering::Less),
        ("1:1.0", "2.0", Ordering::Greater),
        ("1.0a", "1.0b", Ordering::Less),
        ("1.0", "1.0-1", Ordering::Less),
        ("1.0-1", "1.0-2", Ordering::Less),
    ] {
        let actual = compare(Ecosystem::Rpm, left, right);
        assert_eq!(actual, expected, "RPM {left} vs {right}");
    }
}

#[test]
fn arch_versions_follow_pacman_vercmp_semantics() {
    for (left, right, expected) in [
        ("1:1.0", "2.0", Ordering::Greater),
        ("1.0a", "1.0b", Ordering::Less),
        ("1.0", "1.0.1", Ordering::Less),
        ("1.0-1", "1.0-2", Ordering::Less),
        ("1.0+git", "1.0", Ordering::Greater),
        ("1.0_1", "1.0.1", Ordering::Equal),
        ("1.0~rc1", "1.0", Ordering::Greater),
        ("1.0^git1", "1.0", Ordering::Greater),
    ] {
        let actual = compare(Ecosystem::Arch, left, right);
        assert_eq!(actual, expected, "Arch {left} vs {right}");
    }
}

#[test]
fn invalid_versions_fail_closed_with_ecosystem_name() {
    for (ecosystem, left, right, label) in [
        (Ecosystem::Deb, "", "1.0", "Debian"),
        (Ecosystem::Deb, "1.0", "x:1.0", "Debian"),
        (Ecosystem::Rpm, "", "1.0", "RPM"),
        (Ecosystem::Rpm, "1.0", "x:1.0", "RPM"),
        (Ecosystem::Arch, "", "1.0", "Arch"),
        (Ecosystem::Arch, "1.0", "x:1.0", "Arch"),
    ] {
        let error = compare_versions(ecosystem, RequirementKind::Package, left, right).unwrap_err();
        assert!(error.contains(label), "{left} vs {right}: {error}");
    }
    let error =
        compare_versions(Ecosystem::Any, RequirementKind::Package, "1.0", "1.0").unwrap_err();
    assert!(error.contains("Any"), "{error}");
}

#[test]
fn equal_constraints_compare_release_exactly() {
    // Debian
    assert!(!matches(
        Ecosystem::Deb,
        ConstraintOp::Equal,
        "1.0",
        "1.0-1"
    ));
    assert!(matches(
        Ecosystem::Deb,
        ConstraintOp::Equal,
        "1.0-1",
        "1.0-1"
    ));
    assert!(!matches(
        Ecosystem::Deb,
        ConstraintOp::Equal,
        "1.0-1",
        "1.0-2"
    ));
    // RPM
    assert!(!matches(
        Ecosystem::Rpm,
        ConstraintOp::Equal,
        "1.0",
        "1.0-1"
    ));
    assert!(matches(
        Ecosystem::Rpm,
        ConstraintOp::Equal,
        "1.0-1",
        "1.0-1"
    ));
    // Arch：vercmp 在缺 pkgrel 时忽略 pkgrel，因此 1.0 == 1.0-1。
    assert!(matches(
        Ecosystem::Arch,
        ConstraintOp::Equal,
        "1.0",
        "1.0-1"
    ));
    assert!(matches(
        Ecosystem::Arch,
        ConstraintOp::Equal,
        "1.0-1",
        "1.0-1"
    ));
    assert!(!matches(
        Ecosystem::Arch,
        ConstraintOp::Equal,
        "1.0-2",
        "1.0-1"
    ));
}

#[test]
fn arch_missing_pkgrel_matches_vercmp() {
    // 期望值来自系统 `/usr/bin/vercmp`；测试运行时不再调用它。
    for (left, right, expected) in [
        ("1.0", "1.0-1", Ordering::Equal),
        ("1.0-1", "1.0", Ordering::Equal),
        ("1.0-1", "1.0-2", Ordering::Less),
        ("1.0a", "1.0b", Ordering::Less),
        ("1.0", "1.0.1", Ordering::Less),
        ("1:1.0", "2.0", Ordering::Greater),
        ("1.0~rc1", "1.0", Ordering::Greater),
        ("1.0^git1", "1.0", Ordering::Greater),
    ] {
        assert_eq!(
            compare(Ecosystem::Arch, left, right),
            expected,
            "Arch {left} vs {right}（以系统 vercmp 为准）"
        );
    }
    assert!(matches(
        Ecosystem::Arch,
        ConstraintOp::Equal,
        "1.0",
        "1.0-1"
    ));
}

#[test]
fn range_constraints_follow_tilde_caret_and_epoch() {
    // Debian ~
    assert!(!matches(
        Ecosystem::Deb,
        ConstraintOp::GreaterOrEqual,
        "1.0",
        "1.0~rc1"
    ));
    assert!(matches(
        Ecosystem::Deb,
        ConstraintOp::Less,
        "1.0",
        "1.0~rc1"
    ));
    assert!(matches(
        Ecosystem::Deb,
        ConstraintOp::LessOrEqual,
        "1.0",
        "1.0~rc1"
    ));
    // Debian epoch
    assert!(matches(
        Ecosystem::Deb,
        ConstraintOp::GreaterOrEqual,
        "2.0",
        "1:1.0"
    ));
    assert!(!matches(Ecosystem::Deb, ConstraintOp::Less, "2.0", "1:1.0"));

    // RPM ^
    assert!(matches(
        Ecosystem::Rpm,
        ConstraintOp::Greater,
        "1.0",
        "1.0^git1"
    ));
    assert!(matches(
        Ecosystem::Rpm,
        ConstraintOp::GreaterOrEqual,
        "1.0",
        "1.0^git1"
    ));
    assert!(!matches(
        Ecosystem::Rpm,
        ConstraintOp::LessOrEqual,
        "1.0",
        "1.0^git1"
    ));
    // RPM ~
    assert!(!matches(
        Ecosystem::Rpm,
        ConstraintOp::GreaterOrEqual,
        "1.0",
        "1.0~rc1"
    ));
    assert!(matches(
        Ecosystem::Rpm,
        ConstraintOp::Less,
        "1.0",
        "1.0~rc1"
    ));
    // RPM epoch
    assert!(matches(
        Ecosystem::Rpm,
        ConstraintOp::Greater,
        "2.0",
        "1:1.0"
    ));

    // Arch epoch
    assert!(matches(
        Ecosystem::Arch,
        ConstraintOp::GreaterOrEqual,
        "2.0",
        "1:1.0"
    ));
    assert!(!matches(
        Ecosystem::Arch,
        ConstraintOp::Less,
        "2.0",
        "1:1.0"
    ));
    assert!(!matches(
        Ecosystem::Arch,
        ConstraintOp::LessOrEqual,
        "2.0",
        "1:1.0"
    ));
    // Arch 字母段
    assert!(matches(
        Ecosystem::Arch,
        ConstraintOp::Greater,
        "1.0",
        "1.0a"
    ));
    assert!(!matches(
        Ecosystem::Arch,
        ConstraintOp::Equal,
        "1.0",
        "1.0a"
    ));
}

#[test]
fn alias_constraints_intersect_with_ecosystem_semantics() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        r#"
[deb.aliases]
"libssl3" = "any:openssl >= 3.0"
"foo" = "any:bar >= 2.0"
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
}
