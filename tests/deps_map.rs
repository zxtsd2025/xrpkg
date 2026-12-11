//! 生态别名表加载与 legacy `[mappings]` 拒绝测试。

use std::fs;

use tempfile::TempDir;
use xrpkg::deps_map::DependencyMapper;
use xrpkg::ecosystem::{Ecosystem, RequirementKind};

#[test]
fn mapper_generates_alias_only_template_when_missing() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("config/deps_map.toml");

    let mapper = DependencyMapper::load_or_create(&path).unwrap();

    assert!(path.is_file());
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("[mappings]"), "{text}");
    assert!(mapper.alias(Ecosystem::Deb, "libssl3").is_some());
    assert!(mapper.alias(Ecosystem::Arch, "glibc").is_some());
}

#[test]
fn legacy_mappings_are_rejected_instead_of_ignored() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        r#"
[mappings]
"libssl3" = "openssl >= 3.0"
"#,
    )
    .unwrap();

    let error = match DependencyMapper::load_or_create(&path) {
        Ok(_) => panic!("legacy [mappings] 不应加载成功"),
        Err(error) => error,
    };
    assert!(error.contains("legacy [mappings]"), "{error}");
    assert!(error.contains("*.aliases"), "{error}");
    assert!(error.contains("sync"), "{error}");
}

#[test]
fn aliases_are_namespaced_and_keep_target_constraints() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        r#"
[arch.aliases]
"glibc" = "any:glibc >= 2.44"

[deb.aliases]
"libssl3" = "any:openssl >= 3.0"

[rpm.aliases]
"openssl-libs" = "any:openssl >= 3.0"
"rtld(GNU_HASH)" = "any:glibc >= 2.44"
"#,
    )
    .unwrap();
    let mapper = DependencyMapper::load_or_create(&path).unwrap();

    let libssl = mapper.alias(Ecosystem::Deb, "libssl3").unwrap();
    assert_eq!(libssl.ecosystem, Ecosystem::Any);
    assert_eq!(libssl.kind, RequirementKind::Package);
    assert_eq!(libssl.name, "openssl");
    assert_eq!(libssl.constraint.as_ref().unwrap().raw, "3.0");
    assert!(mapper.alias(Ecosystem::Deb, "glibc").is_none());
    assert!(mapper.alias(Ecosystem::Rpm, "rtld(GNU_HASH)").is_some());
}

#[test]
fn invalid_alias_target_is_rejected() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(&path, "[deb.aliases]\n\"libssl3\" = \"openssl >= \"\n").unwrap();

    let error = match DependencyMapper::load_or_create(&path) {
        Ok(_) => panic!("非法别名目标不应加载成功"),
        Err(error) => error,
    };
    assert!(error.contains("目标非法"), "{error}");
}

#[test]
fn soname_alias_keys_are_rejected() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(&path, "[arch.aliases]\n\"libfoo.so\" = \"any:foo\"\n").unwrap();

    let error = match DependencyMapper::load_or_create(&path) {
        Ok(_) => panic!("soname 别名 key 不应加载成功"),
        Err(error) => error,
    };
    assert!(error.contains("soname"), "{error}");
}
