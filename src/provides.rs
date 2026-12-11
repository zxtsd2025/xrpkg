//! provides 索引：元数据提供、ELF DT_SONAME/DT_NEEDED 扫描与本地依赖解析。
//!
//! M1 只打通同生态关系：soname 必须由同生态的 provides 满足；别名只允许
//! 包名/虚拟名，不能把 soname 写进别名表。解析失败一律 fail-closed。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use goblin::elf::Elf;

use crate::deps_map::AliasTable;
use crate::ecosystem::{
    compare_versions, parse_arch_provide, soname_abi_from_name, sort_ecosystems, CapabilityKey,
    ConstraintOp, Ecosystem, PackageId, ProvidedCapability, ProvidedSpec, Requirement,
    RequirementKind, VersionConstraint, VersionKey,
};
use crate::repo::RepoPackage;
use crate::solver::Package;
use crate::state::{InstalledFile, InstalledPackage, LocalDb};
use crate::ui;

/// 跨生态 soname / 文件路径策略。
///
/// 默认只允许 native provider 为非 native 的 soname 和文件路径兜底；非 native
/// 之间的跨生态替换默认关闭，避免把 Arch/Deb/RPM 的 ABI 与路径混在一起。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderPolicy {
    pub native_baseline: bool,
    pub cross_ecosystem_soname: bool,
    pub cross_ecosystem_files: bool,
}

impl Default for ProviderPolicy {
    fn default() -> Self {
        Self {
            native_baseline: true,
            cross_ecosystem_soname: false,
            cross_ecosystem_files: false,
        }
    }
}

impl ProviderPolicy {
    /// 完全按严格同生态规则。
    pub fn strict() -> Self {
        Self {
            native_baseline: false,
            cross_ecosystem_soname: false,
            cross_ecosystem_files: false,
        }
    }
}

/// 一个 provides 索引；条目按插入顺序保存。
#[derive(Clone, Debug, Default)]
pub struct ProvidesIndex {
    entries: Vec<ProvidedCapability>,
}

impl ProvidesIndex {
    /// 从已有条目构造索引。
    pub fn from_capabilities(entries: Vec<ProvidedCapability>) -> Self {
        Self { entries }
    }

    /// 添加一条提供能力。
    pub fn add(&mut self, capability: ProvidedCapability) {
        self.entries.push(capability);
    }

    /// 合并另一个索引。
    pub fn extend(&mut self, other: &Self) {
        self.entries.extend(other.entries.iter().cloned());
    }

    /// 返回所有条目。
    pub fn entries(&self) -> &[ProvidedCapability] {
        &self.entries
    }

    /// 查找第一个满足需求的提供者；`Any` 按 native > arch > rpm > deb 优先。
    pub fn find(&self, requirement: &Requirement) -> Result<Option<&ProvidedCapability>, String> {
        self.find_with_policy(requirement, &ProviderPolicy::strict())
    }

    /// 带跨生态策略查找提供者。
    pub fn find_with_policy(
        &self,
        requirement: &Requirement,
        policy: &ProviderPolicy,
    ) -> Result<Option<&ProvidedCapability>, String> {
        let mut best: Option<(&ProvidedCapability, usize)> = None;
        for entry in &self.entries {
            if !entry.satisfies_with_policy(requirement, policy)? {
                continue;
            }
            let rank = sort_ecosystems(requirement.ecosystem, entry.key.ecosystem);
            match best {
                Some((_, current)) if current <= rank => {}
                _ => best = Some((entry, rank)),
            }
        }
        Ok(best.map(|(entry, _)| entry))
    }

    /// 是否包含某个具体能力（不检查版本）。
    pub fn contains(&self, key: &CapabilityKey) -> bool {
        self.entries.iter().any(|entry| &entry.key == key)
    }
}

/// 已安装文件归属索引：把 `(ecosystem, package, path)` 一次性装入内存。
///
/// 文件路径依赖只在已安装文件清单里查找，不扫描整个 Rootfs；仓库候选没有
/// 文件清单，因此不能用来满足文件路径依赖。
#[derive(Clone, Debug, Default)]
pub struct FileOwners {
    /// 规范化后的相对路径 -> 属主列表（同一路径可被多个生态的包共享）。
    by_path: BTreeMap<String, Vec<(Ecosystem, String)>>,
    /// 目标 Rootfs；用于对需求路径做一次符号链接解析。
    rootfs: Option<PathBuf>,
    canonical_root: Option<PathBuf>,
}

impl FileOwners {
    /// 从数据库文件归属记录构造索引。
    pub fn from_installed(rows: Vec<InstalledFile>) -> Self {
        let mut owners = Self::default();
        for row in rows {
            owners.add(row.ecosystem, &row.package, &row.path);
        }
        owners
    }

    /// 指定目标 Rootfs，启用“需求路径是符号链接时按链接目标再匹配”。
    pub fn with_rootfs(mut self, rootfs: impl Into<PathBuf>) -> Self {
        let rootfs = rootfs.into();
        self.canonical_root = fs::canonicalize(&rootfs).ok();
        self.rootfs = Some(rootfs);
        self
    }

    /// 添加一条文件归属；路径非法时 warning 并跳过该条。
    pub fn add(&mut self, ecosystem: Ecosystem, package: &str, path: &str) {
        match normalize_file_path(path) {
            Ok(path) => {
                let owners = self.by_path.entry(path).or_default();
                let owner = (ecosystem, package.to_string());
                if !owners.contains(&owner) {
                    owners.push(owner);
                }
            }
            Err(error) => ui::warn(&ui::pick(
                format!("已安装文件 `{path}` 无法规范化，跳过文件归属: {error}"),
                format!(
                    "Installed file `{path}` cannot be normalized; skipping ownership: {error}"
                ),
            )),
        }
    }

    /// 按策略查找文件路径需求的已安装属主。
    ///
    /// 路径非法（如含 `..`）时返回 `None`；需要区分错误时用
    /// [`FileOwners::find_checked`]。
    pub fn find(
        &self,
        requirement: &Requirement,
        policy: &ProviderPolicy,
    ) -> Option<(Ecosystem, String)> {
        self.find_checked(requirement, policy).ok().flatten()
    }

    /// 按策略查找属主，并把路径规范化错误返回给调用方。
    pub fn find_checked(
        &self,
        requirement: &Requirement,
        policy: &ProviderPolicy,
    ) -> Result<Option<(Ecosystem, String)>, String> {
        let Some(candidates) = self.candidates(requirement)? else {
            return Ok(None);
        };
        Ok(pick_file_owner(
            &candidates,
            requirement.ecosystem,
            |owner| file_owner_allowed(requirement.ecosystem, owner, policy),
        ))
    }

    /// 忽略策略查找文件属主；用于给出“存在属主但被策略拒绝”的明确错误。
    pub fn find_any(&self, requirement: &Requirement) -> Option<(Ecosystem, String)> {
        self.find_any_checked(requirement).ok().flatten()
    }

    /// 忽略策略查找属主，并把路径规范化错误返回给调用方。
    pub fn find_any_checked(
        &self,
        requirement: &Requirement,
    ) -> Result<Option<(Ecosystem, String)>, String> {
        let Some(candidates) = self.candidates(requirement)? else {
            return Ok(None);
        };
        Ok(pick_file_owner(&candidates, requirement.ecosystem, |_| {
            true
        }))
    }

    /// 规范化需求路径并返回候选属主；必要时按 Rootfs 符号链接再匹配一次。
    fn candidates(
        &self,
        requirement: &Requirement,
    ) -> Result<Option<Vec<(Ecosystem, String)>>, String> {
        let normalized = normalize_file_path(&requirement.name)?;
        if let Some(owners) = self.by_path.get(&normalized) {
            return Ok(Some(owners.clone()));
        }
        let Some(rootfs) = &self.rootfs else {
            return Ok(None);
        };
        let joined = rootfs.join(&normalized);

        // 目录符号链接（如 /bin -> usr/bin）由 canonicalize 跟随。
        if let (Some(root), Ok(canonical)) = (&self.canonical_root, fs::canonicalize(&joined)) {
            if let Ok(relative) = canonical.strip_prefix(root) {
                if let Ok(relative) = normalize_file_path(&relative.to_string_lossy()) {
                    if let Some(owners) = self.by_path.get(&relative) {
                        return Ok(Some(owners.clone()));
                    }
                }
            }
        }

        // 文件本身是符号链接：按链接目标（相对或 chroot 绝对路径）再匹配。
        let metadata = fs::symlink_metadata(&joined).ok();
        if metadata
            .as_ref()
            .is_some_and(|metadata| metadata.file_type().is_symlink())
        {
            if let Ok(target) = fs::read_link(&joined) {
                let relative = if target.is_absolute() {
                    target.strip_prefix("/").unwrap_or(&target).to_path_buf()
                } else {
                    Path::new(&normalized)
                        .parent()
                        .unwrap_or_else(|| Path::new(""))
                        .join(target)
                };
                if let Ok(relative) = normalize_file_path(&relative.to_string_lossy()) {
                    if let Some(owners) = self.by_path.get(&relative) {
                        return Ok(Some(owners.clone()));
                    }
                }
            }
        }
        Ok(None)
    }
}

/// 判断某条文件归属能否满足给定生态的需求。
fn file_owner_allowed(requirement: Ecosystem, owner: Ecosystem, policy: &ProviderPolicy) -> bool {
    if requirement == Ecosystem::Any || requirement == owner {
        return true;
    }
    (owner == Ecosystem::Native && policy.native_baseline) || policy.cross_ecosystem_files
}

/// 在候选中选一个属主：同生态优先，其次 native，再按 arch/rpm/deb 排序。
fn pick_file_owner(
    candidates: &[(Ecosystem, String)],
    requirement: Ecosystem,
    allowed: impl Fn(Ecosystem) -> bool,
) -> Option<(Ecosystem, String)> {
    candidates
        .iter()
        .filter(|(owner, _)| allowed(*owner))
        .min_by_key(|(owner, package)| (file_owner_rank(requirement, *owner), package.clone()))
        .cloned()
}

fn file_owner_rank(requirement: Ecosystem, owner: Ecosystem) -> usize {
    if requirement == Ecosystem::Any {
        return sort_ecosystems(Ecosystem::Any, owner);
    }
    if requirement == owner {
        return 0;
    }
    match owner {
        Ecosystem::Native => 1,
        Ecosystem::Arch => 2,
        Ecosystem::Rpm => 3,
        Ecosystem::Deb => 4,
        Ecosystem::Any => 5,
    }
}

/// 文件路径规范化：去掉前导 `/`、折叠空段和 `.`，拒绝任何 `..` 组件。
pub fn normalize_file_path(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("文件路径为空".to_string());
    }
    let mut parts = Vec::new();
    for segment in raw.split(['/', '\\']) {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(format!("文件路径 `{raw}` 含 `..` 组件，拒绝解析"));
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(format!("文件路径 `{raw}` 规范化后为空"));
    }
    Ok(parts.join("/"))
}

/// 从元数据 provides 构造条目，并自动加入“包提供自身”的能力。
pub fn metadata_provides(
    ecosystem: Ecosystem,
    package: &str,
    package_version: &str,
    specs: &[ProvidedSpec],
) -> Vec<ProvidedCapability> {
    let provider = PackageId {
        ecosystem,
        name: package.to_string(),
    };
    let mut entries = vec![ProvidedCapability {
        key: CapabilityKey {
            ecosystem,
            kind: RequirementKind::Package,
            name: package.to_string(),
        },
        version: Some(VersionKey {
            ecosystem,
            raw: package_version.to_string(),
        }),
        provider: provider.clone(),
        path: None,
    }];

    for spec in specs {
        let version = spec.version.as_ref().map(|version| VersionKey {
            ecosystem,
            raw: version.raw.clone(),
        });
        entries.push(ProvidedCapability {
            key: CapabilityKey {
                ecosystem,
                kind: spec.kind,
                name: spec.name.clone(),
            },
            version,
            provider: provider.clone(),
            path: None,
        });
    }
    dedup_provides(entries)
}

/// 扫描暂存目录中的普通 ELF，提取 DT_SONAME。
///
/// 符号链接和非 ELF 跳过；解析失败只记录 warning，不阻止安装。
pub fn scan_elf_provides(
    root: &Path,
    ecosystem: Ecosystem,
    package: &str,
) -> (Vec<ProvidedCapability>, Vec<String>) {
    let mut warnings = Vec::new();
    let files = walk_files(root, &mut warnings);
    let entries = scan_elf_provides_paths(root, &files, ecosystem, package, &mut warnings);
    (entries, warnings)
}

/// 只扫描指定文件清单（用于 native 回填），路径可以是相对或绝对形式。
pub fn scan_elf_provides_for_files(
    root: &Path,
    files: &[String],
    ecosystem: Ecosystem,
    package: &str,
) -> (Vec<ProvidedCapability>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut paths = Vec::new();
    for file in files {
        let relative = Path::new(file).strip_prefix("/").unwrap_or(Path::new(file));
        let path = root.join(relative);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => continue,
            Ok(metadata) if metadata.is_file() => paths.push(path),
            Ok(_) => {}
            Err(error) => warnings.push(format!(
                "读取 `{}` 元数据失败，跳过 native provides 扫描: {error}",
                path.display()
            )),
        }
    }
    let entries = scan_elf_provides_paths(root, &paths, ecosystem, package, &mut warnings);
    (entries, warnings)
}

fn scan_elf_provides_paths(
    root: &Path,
    files: &[PathBuf],
    ecosystem: Ecosystem,
    package: &str,
    warnings: &mut Vec<String>,
) -> Vec<ProvidedCapability> {
    let mut entries = BTreeMap::new();
    for file in files {
        let relative = relative_path(root, file);
        let Some(bytes) = read_elf(file, warnings) else {
            continue;
        };
        let elf = match Elf::parse(&bytes) {
            Ok(elf) => elf,
            Err(error) => {
                warnings.push(format!(
                    "解析 ELF `{}` 失败，跳过 provides 扫描: {error}",
                    file.display()
                ));
                continue;
            }
        };
        let Some(soname) = elf.soname else {
            continue;
        };
        let key = CapabilityKey {
            ecosystem,
            kind: RequirementKind::Soname,
            name: soname.to_string(),
        };
        // 同一个 soname 只记录一次，路径保留第一个。
        entries
            .entry(key.clone())
            .or_insert_with(|| ProvidedCapability {
                key,
                version: soname_abi_from_name(soname).map(|raw| VersionKey { ecosystem, raw }),
                provider: PackageId {
                    ecosystem,
                    name: package.to_string(),
                },
                path: Some(relative.clone()),
            });
    }
    entries.into_values().collect()
}

/// 扫描暂存目录中的 DT_NEEDED；返回（文件相对路径, soname 列表）。
pub fn scan_elf_needed(root: &Path, warnings: &mut Vec<String>) -> Vec<(PathBuf, Vec<String>)> {
    let mut needed = Vec::new();
    for file in walk_files(root, warnings) {
        let Some(bytes) = read_elf(&file, warnings) else {
            continue;
        };
        let elf = match Elf::parse(&bytes) {
            Ok(elf) => elf,
            Err(error) => {
                warnings.push(format!(
                    "解析 ELF `{}` 失败，跳过 DT_NEEDED 校验: {error}",
                    file.display()
                ));
                continue;
            }
        };
        if elf.libraries.is_empty() {
            continue;
        }
        needed.push((
            relative_path(root, &file),
            elf.libraries
                .iter()
                .map(|library| library.to_string())
                .collect(),
        ));
    }
    needed
}

/// 检查 DT_NEEDED 闭包；返回缺失项，每项格式 `soname ← 文件`。
pub fn missing_needed(
    needed: &[(PathBuf, Vec<String>)],
    ecosystem: Ecosystem,
    local: &ProvidesIndex,
    installed: &ProvidesIndex,
    policy: &ProviderPolicy,
) -> Result<Vec<String>, String> {
    let mut missing = Vec::new();
    for (path, libraries) in needed {
        for library in libraries {
            let requirement =
                Requirement::new(ecosystem, RequirementKind::Soname, library.clone(), None);
            if local.find_with_policy(&requirement, policy)?.is_none()
                && installed.find_with_policy(&requirement, policy)?.is_none()
            {
                missing.push(format!(
                    "{} ← /{}",
                    library,
                    path.to_string_lossy().replace('\\', "/")
                ));
            }
        }
    }
    Ok(missing)
}

/// 一次依赖解析的上下文。
pub struct ResolveContext<'a> {
    pub installed_provides: &'a ProvidesIndex,
    pub local_provides: &'a ProvidesIndex,
    /// 仓库索引中尚未安装、但可参与依赖满足的 provides（仓库 Arch 新模型）。
    pub repository_provides: &'a ProvidesIndex,
    /// 已安装文件归属，用于文件路径依赖。
    pub file_owners: &'a FileOwners,
    pub installed_packages: &'a [InstalledPackage],
    pub candidates: &'a [Package],
    pub aliases: &'a AliasTable,
    pub policy: ProviderPolicy,
}

/// 一条解析成功的需求，`provider` 用于终端报告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRequirement {
    pub requirement: Requirement,
    pub provider: String,
}

/// 解析一组需求；替代项按顺序尝试，全部失败才返回错误。
pub fn resolve_requirements(
    context: &ResolveContext<'_>,
    requirements: &[Requirement],
) -> Result<Vec<ResolvedRequirement>, String> {
    let mut resolved = Vec::new();
    for requirement in requirements {
        resolved.push(resolve_requirement(context, requirement)?);
    }
    Ok(resolved)
}

/// 解析一条需求，并汇总每个替代项的失败原因。
pub fn resolve_requirement(
    context: &ResolveContext<'_>,
    requirement: &Requirement,
) -> Result<ResolvedRequirement, String> {
    let mut attempts = vec![requirement.without_alternatives()];
    attempts.extend(requirement.alternatives.iter().cloned());
    let mut failures = Vec::new();

    for attempt in &attempts {
        match try_resolve(context, attempt) {
            Ok(Some(provider)) => {
                return Ok(ResolvedRequirement {
                    requirement: attempt.clone(),
                    provider,
                })
            }
            Ok(None) => failures.push(format!("`{attempt}`: 未找到提供者")),
            Err(error) => failures.push(format!("`{attempt}`: {error}")),
        }
    }

    Err(format!(
        "无法满足依赖 `{requirement}`；{}",
        failures.join("；")
    ))
}

/// 合并源需求约束和别名目标约束；只支持同方向下界/上界求更强。
fn combine_alias_constraints(
    source: &Requirement,
    target: &Requirement,
) -> Result<Option<VersionConstraint>, String> {
    let Some(source_constraint) = &source.constraint else {
        return Ok(target.constraint.clone());
    };
    let Some(target_constraint) = &target.constraint else {
        return Ok(Some(source_constraint.clone()));
    };
    let source_text = source_constraint.to_string();
    let target_text = target_constraint.to_string();
    let error = |reason: &str| {
        Err(format!(
            "别名约束求交失败：源约束 `{source_text}`，目标约束 `{target_text}`；{reason}"
        ))
    };

    if source_constraint.op == ConstraintOp::Equal || target_constraint.op == ConstraintOp::Equal {
        let (equal, other, equal_is_source) = if source_constraint.op == ConstraintOp::Equal {
            (source_constraint, target_constraint, true)
        } else {
            (target_constraint, source_constraint, false)
        };
        if other.op == ConstraintOp::Equal {
            let ecosystem = comparison_ecosystem(source, target);
            let ordering =
                compare_versions(ecosystem, RequirementKind::Package, &equal.raw, &other.raw)
                    .map_err(|error| format!("别名约束求交无法比较版本: {error}"))?;
            if ordering == std::cmp::Ordering::Equal {
                return Ok(Some(equal.clone()));
            }
            return error("两个 = 约束的版本不同");
        }
        let ecosystem = comparison_ecosystem(source, target);
        if !constraint_allows(other, ecosystem, &equal.raw)? {
            return error(if equal_is_source {
                "源 = 版本不满足目标约束"
            } else {
                "目标 = 版本不满足源约束"
            });
        }
        return Ok(Some(equal.clone()));
    }

    let source_lower = is_lower(source_constraint.op);
    let target_lower = is_lower(target_constraint.op);
    if source_lower != target_lower {
        return error("M2B 不支持上下界混合方向（fail-closed）");
    }
    let ecosystem = comparison_ecosystem(source, target);
    let ordering = compare_versions(
        ecosystem,
        RequirementKind::Package,
        &source_constraint.raw,
        &target_constraint.raw,
    )
    .map_err(|error| format!("别名约束求交无法比较版本: {error}"))?;
    let chosen = if source_lower {
        match ordering {
            std::cmp::Ordering::Less => target_constraint.clone(),
            std::cmp::Ordering::Greater => source_constraint.clone(),
            std::cmp::Ordering::Equal => {
                if source_constraint.op == ConstraintOp::Greater {
                    source_constraint.clone()
                } else if target_constraint.op == ConstraintOp::Greater {
                    target_constraint.clone()
                } else {
                    source_constraint.clone()
                }
            }
        }
    } else {
        match ordering {
            std::cmp::Ordering::Less => source_constraint.clone(),
            std::cmp::Ordering::Greater => target_constraint.clone(),
            std::cmp::Ordering::Equal => {
                if source_constraint.op == ConstraintOp::Less {
                    source_constraint.clone()
                } else if target_constraint.op == ConstraintOp::Less {
                    target_constraint.clone()
                } else {
                    source_constraint.clone()
                }
            }
        }
    };
    Ok(Some(chosen))
}

fn is_lower(op: ConstraintOp) -> bool {
    matches!(op, ConstraintOp::Greater | ConstraintOp::GreaterOrEqual)
}

fn comparison_ecosystem(source: &Requirement, target: &Requirement) -> Ecosystem {
    if target.ecosystem != Ecosystem::Any {
        target.ecosystem
    } else if source.ecosystem != Ecosystem::Any {
        source.ecosystem
    } else {
        Ecosystem::Native
    }
}

fn constraint_allows(
    constraint: &VersionConstraint,
    ecosystem: Ecosystem,
    version: &str,
) -> Result<bool, String> {
    let ordering = compare_versions(
        ecosystem,
        RequirementKind::Package,
        version,
        &constraint.raw,
    )?;
    Ok(match constraint.op {
        ConstraintOp::Equal => ordering.is_eq(),
        ConstraintOp::Greater => ordering.is_gt(),
        ConstraintOp::GreaterOrEqual => ordering.is_ge(),
        ConstraintOp::Less => ordering.is_lt(),
        ConstraintOp::LessOrEqual => ordering.is_le(),
    })
}

fn try_resolve(
    context: &ResolveContext<'_>,
    requirement: &Requirement,
) -> Result<Option<String>, String> {
    if requirement.kind == RequirementKind::Rich {
        return Err("不支持 rich dependency".to_string());
    }
    if requirement.kind == RequirementKind::FilePath {
        return resolve_file_path(context, requirement);
    }
    if let Some(provider) = find_provider(context, requirement)? {
        return Ok(Some(provider));
    }
    if requirement.kind == RequirementKind::Soname {
        return Ok(None);
    }

    // 先查已安装包名，再查别名，最后查仓库候选。
    if let Some(provider) = find_installed_package(context.installed_packages, requirement)? {
        return Ok(Some(provider));
    }
    if let Some(alias) = context
        .aliases
        .lookup(requirement.ecosystem, &requirement.name)
    {
        let mut alias = alias.clone().without_alternatives();
        alias.constraint = combine_alias_constraints(requirement, &alias)?;
        if let Some(provider) = find_provider(context, &alias)? {
            return Ok(Some(format!("{provider} (alias `{}`)", requirement.name)));
        }
        if let Some(provider) = find_installed_package(context.installed_packages, &alias)? {
            return Ok(Some(format!("{provider} (alias `{}`)", requirement.name)));
        }
        if let Some(provider) = find_candidate(context.candidates, &alias)? {
            return Ok(Some(format!("{provider} (alias `{}`)", requirement.name)));
        }
        return Err(format!(
            "别名 `{}` -> `{alias}` 未找到满足约束的提供者（源约束 {}，目标约束 {}）",
            requirement.name,
            requirement
                .constraint
                .as_ref()
                .map_or("(无)".to_string(), ToString::to_string),
            alias
                .constraint
                .as_ref()
                .map_or("(无)".to_string(), ToString::to_string)
        ));
    }
    if let Some(provider) = find_candidate(context.candidates, requirement)? {
        return Ok(Some(provider));
    }
    Ok(None)
}

/// 解析文件路径依赖：只查已安装文件归属，并套用跨生态策略。
///
/// 仓库候选没有文件清单，因此这里不会凭空为仓库包生成文件归属。
fn resolve_file_path(
    context: &ResolveContext<'_>,
    requirement: &Requirement,
) -> Result<Option<String>, String> {
    let normalized = normalize_file_path(&requirement.name)?;
    if let Some((ecosystem, package)) = context
        .file_owners
        .find_checked(requirement, &context.policy)?
    {
        return Ok(Some(format!("{ecosystem}:{package} (file /{normalized})")));
    }
    if let Some((ecosystem, package)) = context.file_owners.find_any_checked(requirement)? {
        let flag = if ecosystem == Ecosystem::Native && !context.policy.native_baseline {
            "--allow-cross-ecosystem-files（native_baseline 已关闭）"
        } else {
            "--allow-cross-ecosystem-files"
        };
        return Err(format!(
            "文件 `/{normalized}` 由 {ecosystem}:{package} 拥有，但跨生态文件策略默认关闭；如确需混装，请加 {flag}"
        ));
    }
    Err(format!(
        "未找到已安装包提供文件 `/{normalized}`；仓库候选没有文件清单，无法用仓库包满足文件路径依赖"
    ))
}

fn find_provider(
    context: &ResolveContext<'_>,
    requirement: &Requirement,
) -> Result<Option<String>, String> {
    if let Some(entry) = context
        .local_provides
        .find_with_policy(requirement, &context.policy)?
    {
        return Ok(Some(format!(
            "{}:{}",
            entry.provider.ecosystem, entry.provider.name
        )));
    }
    if let Some(entry) = context
        .installed_provides
        .find_with_policy(requirement, &context.policy)?
    {
        return Ok(Some(format!(
            "{}:{} (installed)",
            entry.provider.ecosystem, entry.provider.name
        )));
    }
    if let Some(entry) = context
        .repository_provides
        .find_with_policy(requirement, &context.policy)?
    {
        return Ok(Some(format!(
            "{}:{} (repository)",
            entry.provider.ecosystem, entry.provider.name
        )));
    }
    Ok(None)
}

fn find_installed_package(
    installed: &[InstalledPackage],
    requirement: &Requirement,
) -> Result<Option<String>, String> {
    if !matches!(
        requirement.kind,
        RequirementKind::Package | RequirementKind::Virtual
    ) {
        return Ok(None);
    }
    for package in installed {
        if package.name != requirement.name {
            continue;
        }
        let ecosystem = match requirement.ecosystem {
            Ecosystem::Any => package.ecosystem,
            ecosystem => {
                if ecosystem != package.ecosystem {
                    continue;
                }
                ecosystem
            }
        };
        if version_matches(
            ecosystem,
            RequirementKind::Package,
            requirement.constraint.as_ref(),
            &package.version_raw,
        )? {
            return Ok(Some(format!("{ecosystem}:{} (installed)", package.name)));
        }
    }
    Ok(None)
}

fn find_candidate(
    candidates: &[Package],
    requirement: &Requirement,
) -> Result<Option<String>, String> {
    if !matches!(
        requirement.kind,
        RequirementKind::Package | RequirementKind::Virtual
    ) {
        return Ok(None);
    }
    if !matches!(requirement.ecosystem, Ecosystem::Any | Ecosystem::Native) {
        return Ok(None);
    }
    for package in candidates {
        if package.name != requirement.name {
            continue;
        }
        let raw = package.version.to_string();
        if version_matches(
            Ecosystem::Native,
            RequirementKind::Package,
            requirement.constraint.as_ref(),
            &raw,
        )? {
            return Ok(Some(format!("native:{} (repository)", package.name)));
        }
    }
    Ok(None)
}

fn version_matches(
    ecosystem: Ecosystem,
    kind: RequirementKind,
    constraint: Option<&VersionConstraint>,
    provided_raw: &str,
) -> Result<bool, String> {
    let Some(constraint) = constraint else {
        return Ok(true);
    };
    let ordering = compare_versions(ecosystem, kind, provided_raw, &constraint.raw)?;
    Ok(match constraint.op {
        crate::ecosystem::ConstraintOp::Equal => ordering.is_eq(),
        crate::ecosystem::ConstraintOp::Greater => ordering.is_gt(),
        crate::ecosystem::ConstraintOp::GreaterOrEqual => ordering.is_ge(),
        crate::ecosystem::ConstraintOp::Less => ordering.is_lt(),
        crate::ecosystem::ConstraintOp::LessOrEqual => ordering.is_le(),
    })
}

/// 只对 ELF 文件读取完整内容；先读 4 字节 magic，避免大字体/数据文件全量 IO。
fn read_elf(path: &Path, warnings: &mut Vec<String>) -> Option<Vec<u8>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            warnings.push(format!(
                "打开 `{}` 失败，跳过 ELF 扫描: {error}",
                path.display()
            ));
            return None;
        }
    };
    let mut magic = [0u8; 4];
    let mut filled = 0;
    while filled < magic.len() {
        match file.read(&mut magic[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) => {
                warnings.push(format!(
                    "读取 `{}` 失败，跳过 ELF 扫描: {error}",
                    path.display()
                ));
                return None;
            }
        }
    }
    if filled < magic.len() {
        // 短文件不是 ELF，静默跳过；只有 open/read 失败才 warning。
        return None;
    }
    if &magic != b"\x7fELF" {
        return None;
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&magic);
    if let Err(error) = file.read_to_end(&mut bytes) {
        warnings.push(format!(
            "读取 ELF `{}` 失败，跳过 ELF 扫描: {error}",
            path.display()
        ));
        return None;
    }
    Some(bytes)
}

/// 递归列出普通文件；符号链接和目录不进入结果。
fn walk_files(root: &Path, warnings: &mut Vec<String>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                warnings.push(format!(
                    "读取目录 `{}` 失败，跳过: {error}",
                    directory.display()
                ));
                continue;
            }
        };
        let mut paths = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    warnings.push(format!(
                        "读取 `{}` 元数据失败，跳过: {error}",
                        path.display()
                    ));
                    continue;
                }
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
            if metadata.is_dir() {
                pending.push(path);
            } else if metadata.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

fn relative_path(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

/// 合并 provides，并按 (生态, 种类, 名字, 版本) 去重。
pub fn dedup_provides(entries: Vec<ProvidedCapability>) -> Vec<ProvidedCapability> {
    let mut unique = BTreeMap::new();
    for entry in entries {
        let key = (
            entry.key.clone(),
            entry.version.as_ref().map(|version| version.raw.clone()),
        );
        unique.entry(key).or_insert(entry);
    }
    unique.into_values().collect()
}

/// 为旧系统回填已安装 provides（native/arch/deb/rpm）。
///
/// 只处理还没有 Soname provides 的包；按 `installed_files` 扫描挂载的
/// Rootfs，不遍历整个文件系统。Rootfs 不存在时静默跳过；不可读时 warning；
/// 单文件缺失由扫描 warning 记录。只写缺失项，重复调用不重复写。
///
/// provides 表只在循环外读取一次并按包分组，避免包数增长时反复全表查询。
pub fn backfill_installed_provides(db: &mut LocalDb, rootfs: &Path) -> Result<(), String> {
    if !rootfs.exists() {
        return Ok(());
    }
    if !rootfs.is_dir() {
        ui::warn(&ui::pick(
            format!("Rootfs `{}` 不是目录，跳过 provides 回填", rootfs.display()),
            format!(
                "Rootfs `{}` is not a directory; skipping provides backfill",
                rootfs.display()
            ),
        ));
        return Ok(());
    }

    let packages = db.list_installed()?;
    // 单次快照；每个包的旧 provides 从内存分组里取，不再逐包查询。
    let existing = group_provides_by_package(db.list_provides()?);
    for package in packages {
        if db.package_has_soname_provides(package.ecosystem, &package.name)? {
            continue;
        }
        let files = db.list_files(package.ecosystem, &package.name)?;
        let (elf_provides, warnings) =
            scan_elf_provides_for_files(rootfs, &files, package.ecosystem, &package.name);
        for warning in warnings {
            ui::warn(&warning);
        }
        let mut provides = existing
            .get(&(package.ecosystem, package.name.clone()))
            .cloned()
            .unwrap_or_default();
        provides.extend(metadata_provides(
            package.ecosystem,
            &package.name,
            &package.version_raw,
            &[],
        ));
        provides.extend(elf_provides);
        let provides = dedup_provides(provides);
        db.replace_package_provides(package.ecosystem, &package.name, &provides)?;
    }
    Ok(())
}

/// 按 `(ecosystem, package)` 分组 provides；回填和诊断共用。
pub fn group_provides_by_package(
    entries: Vec<ProvidedCapability>,
) -> BTreeMap<(Ecosystem, String), Vec<ProvidedCapability>> {
    let mut grouped = BTreeMap::new();
    for entry in entries {
        grouped
            .entry((entry.provider.ecosystem, entry.provider.name.clone()))
            .or_insert_with(Vec::new)
            .push(entry);
    }
    grouped
}

/// 从仓库索引中的 Arch 条目构造 provides 索引（未安装、可用于预检）。
///
/// v2 条目 `provides = Some(...)`；v1 缺失字段的条目跳过。单个条目 provides
/// 解析失败只 warning 并跳过该条目，不中断其他包的安装。
pub fn repository_provides(entries: &[RepoPackage]) -> Result<ProvidesIndex, String> {
    let mut provides = Vec::new();
    for entry in entries {
        if entry.origin.as_deref() != Some("arch") {
            continue;
        }
        let Some(raw_provides) = &entry.provides else {
            continue;
        };
        let mut specs = Vec::with_capacity(raw_provides.len());
        let mut broken = false;
        for provide in raw_provides {
            match parse_arch_provide(provide) {
                Ok(spec) => specs.push(spec),
                Err(error) => {
                    ui::warn(&ui::pick(
                        format!(
                            "仓库 Arch 包 `{}` 的 provides 条目 `{provide}` 非法，跳过该条目: {error}",
                            entry.name
                        ),
                        format!(
                            "Invalid provides entry `{provide}` in repository Arch package `{}`; skipping this entry: {error}",
                            entry.name
                        ),
                    ));
                    broken = true;
                    break;
                }
            }
        }
        if broken {
            continue;
        }
        provides.extend(metadata_provides(
            Ecosystem::Arch,
            &entry.name,
            &entry.version,
            &specs,
        ));
    }
    Ok(ProvidesIndex::from_capabilities(dedup_provides(provides)))
}
