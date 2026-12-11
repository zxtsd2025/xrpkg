//! 三生态元数据解析与别名命名空间的集成测试。

mod common;

use std::fs::{self, File};
use std::io::{Cursor, Write};

use flate2::write::GzEncoder;
use flate2::Compression;
use rpm::{Dependency, PackageBuilder};
use tar::{Builder, Header};
use tempfile::TempDir;
use xrpkg::compat_arch::parse_arch_metadata;
use xrpkg::compat_deb::parse_deb_metadata;
use xrpkg::compat_rpm::parse_rpm_metadata;
use xrpkg::deps_map::DependencyMapper;
use xrpkg::ecosystem::{parse_rpm_provide, parse_rpm_requirement, Ecosystem, RequirementKind};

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

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn append_ar(builder: &mut ar::Builder<File>, name: &[u8], data: &[u8]) {
    let header = ar::Header::new(name.to_vec(), data.len() as u64);
    builder.append(&header, Cursor::new(data)).unwrap();
}

fn write_deb(path: &std::path::Path, control: &str) {
    let control_tar = tar_bytes(&[("./control", control.as_bytes(), 0o644)]);
    let data_tar = tar_bytes(&[("./usr/share/fixture/readme", b"fixture\n", 0o644)]);
    let file = File::create(path).unwrap();
    let mut builder = ar::Builder::new(file);
    append_ar(&mut builder, b"debian-binary", b"2.0\n");
    append_ar(&mut builder, b"control.tar.gz", &gzip(&control_tar));
    append_ar(&mut builder, b"data.tar.gz", &gzip(&data_tar));
    builder.into_inner().unwrap();
}

fn write_arch(path: &std::path::Path, pkginfo: &str) {
    let tar = tar_bytes(&[
        (".PKGINFO", pkginfo.as_bytes(), 0o644),
        ("./usr/share/fixture/readme", b"fixture\n", 0o644),
    ]);
    let file = File::create(path).unwrap();
    let mut encoder = zstd::stream::write::Encoder::new(file, 3).unwrap();
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap();
}

#[test]
fn parses_arch_metadata_requirements_and_provides() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("fixture.pkg.tar.zst");
    write_arch(
        &path,
        "pkgname = fixture-arch\n\
         pkgver = 1.0-1\n\
         depend = glibc>=2.44\n\
         depend = libfoo.so=1-64\n\
         provides = fixture-virtual=2.0\n\
         provides = libfixture.so=1-64\n\
         conflict = old-fixture\n",
    );

    let metadata = parse_arch_metadata(&path).unwrap();
    let requirements = metadata.requirements().unwrap();
    assert_eq!(requirements.len(), 2);
    assert_eq!(requirements[0].kind, RequirementKind::Package);
    assert_eq!(requirements[1].kind, RequirementKind::Soname);
    assert_eq!(requirements[1].name, "libfoo.so");
    assert_eq!(requirements[1].constraint.as_ref().unwrap().raw, "1");

    let provides = metadata.provided_capabilities().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libfixture.so"
            && entry.version.as_ref().unwrap().raw == "1"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Package
            && entry.key.name == "fixture-virtual"));
    assert_eq!(metadata.conflicts, ["old-fixture"]);
}

#[test]
fn parses_rpm_metadata_requirements_and_provides() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("fixture.rpm");
    let mut builder = PackageBuilder::new("fixture-rpm", "1.0", "MIT", "x86_64", "fixture");
    builder
        .release("1")
        .requires(Dependency::any("libssl.so.3()(64bit)"))
        .requires(Dependency::any("pkgconfig(zlib) >= 1.2"))
        .requires(Dependency::any("/usr/bin/sh"))
        .requires(Dependency::rpmlib("CompressedFileNames", "3.0.4-1"))
        .requires(Dependency::greater_eq("glibc", "2.17"))
        .provides(Dependency::any("libfixture.so.1()(64bit)"))
        .provides(Dependency::any("fixture-virtual = 2.0"))
        .with_file_contents(
            b"payload\n".to_vec(),
            rpm::FileOptions::new("/usr/share/fixture/readme"),
        )
        .unwrap();
    builder.build().unwrap().write_file(&path).unwrap();

    let metadata = parse_rpm_metadata(&path).unwrap();
    let requirements = metadata.requirements().unwrap();
    assert!(requirements
        .iter()
        .any(|requirement| requirement.kind == RequirementKind::Soname
            && requirement.name == "libssl.so.3"));
    assert!(requirements
        .iter()
        .any(|requirement| requirement.kind == RequirementKind::Virtual
            && requirement.name == "pkgconfig(zlib)"));
    assert!(requirements
        .iter()
        .any(|requirement| requirement.kind == RequirementKind::FilePath
            && requirement.name == "/usr/bin/sh"));
    let glibc = requirements
        .iter()
        .find(|requirement| requirement.name == "glibc")
        .unwrap();
    assert_eq!(glibc.constraint.as_ref().unwrap().raw, "2.17");

    let provides = metadata.provided_capabilities().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Soname
            && entry.key.name == "libfixture.so.1"
            && entry.version.as_ref().unwrap().raw == "1"));
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Package
            && entry.key.name == "fixture-virtual"));
    assert!(parse_rpm_requirement("(foo or bar)").is_err());
    let ssl = parse_rpm_provide("libssl.so.3()(64bit)").unwrap().unwrap();
    assert_eq!(ssl.kind, RequirementKind::Soname);
    assert_eq!(ssl.name, "libssl.so.3");
    assert_eq!(ssl.version.unwrap().raw, "3");
}

#[test]
fn parses_debian_alternatives_and_provides() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("fixture.deb");
    write_deb(
        &path,
        "Package: fixture-deb\n\
         Version: 1.0-1\n\
         Architecture: amd64\n\
         Depends: a (>= 1), b:any | c:amd64, d (<< 2)\n\
         Pre-Depends: pre (>= 3)\n\
         Provides: fixture-virtual (= 2.0), another-virtual\n\
         Conflicts: old-fixture\n\
         Description: fixture\n",
    );

    let metadata = parse_deb_metadata(&path).unwrap();
    let requirements = metadata.requirements().unwrap();
    assert_eq!(requirements.len(), 4);
    assert_eq!(requirements[1].name, "b");
    assert_eq!(requirements[1].alternatives.len(), 1);
    assert_eq!(requirements[1].alternatives[0].name, "c");
    assert_eq!(requirements[2].constraint.as_ref().unwrap().raw, "2");
    assert_eq!(requirements[3].name, "pre");

    let provides = metadata.provided_capabilities().unwrap();
    assert!(provides
        .iter()
        .any(|entry| entry.key.kind == RequirementKind::Virtual
            && entry.key.name == "fixture-virtual"
            && entry.version.as_ref().unwrap().raw == "2.0"));
    assert_eq!(metadata.conflicts.as_deref(), Some("old-fixture"));
}

#[test]
fn aliases_are_namespaced_per_ecosystem() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        r#"
[deb.aliases]
"shared-name" = "any:deb-target >= 1.0"

[rpm.aliases]
"shared-name" = "any:rpm-target >= 2.0"
"#,
    )
    .unwrap();
    let mapper = DependencyMapper::load_or_create(&path).unwrap();

    let deb = mapper.alias(Ecosystem::Deb, "shared-name").unwrap();
    let rpm = mapper.alias(Ecosystem::Rpm, "shared-name").unwrap();
    assert_eq!(deb.name, "deb-target");
    assert_eq!(rpm.name, "rpm-target");
    assert!(mapper.alias(Ecosystem::Arch, "shared-name").is_none());
}

#[test]
fn soname_keys_are_rejected_in_alias_tables() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        "[deb.aliases]\n\"libfoo.so\" = \"any:libfoo >= 1.0\"\n",
    )
    .unwrap();

    let error = DependencyMapper::load_or_create(&path).unwrap_err();

    assert!(error.contains("soname"), "{error}");
}

#[test]
fn soname_targets_are_rejected_in_alias_tables() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("deps_map.toml");
    fs::write(
        &path,
        "[deb.aliases]\n\"libfoo\" = \"any:libbar.so >= 1.0\"\n",
    )
    .unwrap();

    let error = DependencyMapper::load_or_create(&path).unwrap_err();

    assert!(error.contains("soname"), "{error}");
}
