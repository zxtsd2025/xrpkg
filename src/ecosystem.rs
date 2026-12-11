//! 三生态能力模型：Ecosystem 命名空间、结构化 Requirement 与提供能力。
//!
//! 本模块只做“纯数据 + 解析 + 最小版本比较”，不读写文件、不访问数据库。
//! 兼容轨道把 `.deb`/`.rpm`/`.pkg.tar.zst` 的元数据解析成这里的结构，再由
//! `provides` 模块建立索引并解析依赖。

use std::cmp::Ordering;
use std::fmt;
use std::path::PathBuf;

/// 能力所属生态。`Any` 只允许出现在别名目标中，用于跨生态的包名/虚拟名。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ecosystem {
    Native,
    Arch,
    Deb,
    Rpm,
    Any,
}

impl Ecosystem {
    /// 数据库和配置文件中使用的稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Arch => "arch",
            Self::Deb => "deb",
            Self::Rpm => "rpm",
            Self::Any => "any",
        }
    }

    /// 从稳定字符串解析；未知名称返回错误。
    pub fn parse(input: &str) -> Result<Self, String> {
        match input.trim().to_ascii_lowercase().as_str() {
            "native" => Ok(Self::Native),
            "arch" => Ok(Self::Arch),
            "deb" | "debian" => Ok(Self::Deb),
            "rpm" => Ok(Self::Rpm),
            "any" => Ok(Self::Any),
            other => Err(format!("未知生态 `{other}`")),
        }
    }

    /// 是否为具体生态（不是 `Any`）。
    pub fn is_concrete(self) -> bool {
        self != Self::Any
    }
}

impl fmt::Display for Ecosystem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// 需求/提供能力的种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RequirementKind {
    Package,
    Soname,
    Virtual,
    FilePath,
    Rich,
}

impl RequirementKind {
    /// 数据库和配置文件中使用的稳定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Soname => "soname",
            Self::Virtual => "virtual",
            Self::FilePath => "file",
            Self::Rich => "rich",
        }
    }

    /// 从稳定字符串解析。
    pub fn parse(input: &str) -> Result<Self, String> {
        match input {
            "package" => Ok(Self::Package),
            "soname" => Ok(Self::Soname),
            "virtual" => Ok(Self::Virtual),
            "file" => Ok(Self::FilePath),
            "rich" => Ok(Self::Rich),
            other => Err(format!("未知能力种类 `{other}`")),
        }
    }
}

impl fmt::Display for RequirementKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// 版本约束操作符；`<</>>` 是 Debian 的双字符形式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintOp {
    Equal,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl ConstraintOp {
    /// 规范文本。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::Greater => ">",
            Self::GreaterOrEqual => ">=",
            Self::Less => "<",
            Self::LessOrEqual => "<=",
        }
    }
}

impl fmt::Display for ConstraintOp {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// 一个版本约束；保留原始字符串，比较时才解释。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionConstraint {
    pub op: ConstraintOp,
    pub raw: String,
}

impl VersionConstraint {
    /// 判断候选版本是否满足约束。
    pub fn matches(&self, provided: &ProvidedCapability) -> Result<bool, String> {
        let Some(version) = &provided.version else {
            return Ok(false);
        };
        // `=` 也走生态比较器：Debian/RPM/Arch 的 revision 缺省为空，
        // 因此 `=1.0` 不会匹配 `1.0-1`，不再使用 M1 的特判。
        let ordering = compare_versions(
            provided.key.ecosystem,
            provided.key.kind,
            &version.raw,
            &self.raw,
        )?;
        Ok(match self.op {
            ConstraintOp::Equal => ordering == Ordering::Equal,
            ConstraintOp::Greater => ordering == Ordering::Greater,
            ConstraintOp::GreaterOrEqual => ordering != Ordering::Less,
            ConstraintOp::Less => ordering == Ordering::Less,
            ConstraintOp::LessOrEqual => ordering != Ordering::Greater,
        })
    }
}

impl fmt::Display for VersionConstraint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} {}", self.op, self.raw)
    }
}

/// 一条结构化需求；`alternatives` 对应 Debian 的 `a | b`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub ecosystem: Ecosystem,
    pub kind: RequirementKind,
    pub name: String,
    pub constraint: Option<VersionConstraint>,
    pub alternatives: Vec<Requirement>,
}

impl Requirement {
    /// 创建无替代项的需求。
    pub fn new(
        ecosystem: Ecosystem,
        kind: RequirementKind,
        name: impl Into<String>,
        constraint: Option<VersionConstraint>,
    ) -> Self {
        Self {
            ecosystem,
            kind,
            name: name.into(),
            constraint,
            alternatives: Vec::new(),
        }
    }

    /// 去掉替代项后的自身副本，供解析器逐项尝试。
    pub fn without_alternatives(&self) -> Self {
        let mut requirement = self.clone();
        requirement.alternatives.clear();
        requirement
    }
}

impl fmt::Display for Requirement {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.ecosystem, self.name)?;
        if let Some(constraint) = &self.constraint {
            write!(formatter, " {constraint}")?;
        }
        if !self.alternatives.is_empty() {
            let alternatives = self
                .alternatives
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" | ");
            write!(formatter, " | {alternatives}")?;
        }
        Ok(())
    }
}

/// 提供能力的唯一标识。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CapabilityKey {
    pub ecosystem: Ecosystem,
    pub kind: RequirementKind,
    pub name: String,
}

/// 包身份。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PackageId {
    pub ecosystem: Ecosystem,
    pub name: String,
}

/// 版本字面量；比较规则由生态和种类决定。
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VersionKey {
    pub ecosystem: Ecosystem,
    pub raw: String,
}

/// 一条提供能力；`path` 记录 soname 来自哪个包内文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvidedCapability {
    pub key: CapabilityKey,
    pub version: Option<VersionKey>,
    pub provider: PackageId,
    pub path: Option<PathBuf>,
}

impl ProvidedCapability {
    /// 判断本条提供是否满足需求。
    ///
    /// 包名/虚拟能力可以互相满足；soname 和文件路径必须同类。`Any` 需求只
    /// 对包名/虚拟能力开放，且不会匹配 soname。
    pub fn satisfies(&self, requirement: &Requirement) -> Result<bool, String> {
        if requirement.kind == RequirementKind::Rich {
            return Err(format!("不支持 rich dependency `{}`", requirement.name));
        }
        if requirement.kind == RequirementKind::Soname && self.key.kind != RequirementKind::Soname {
            return Ok(false);
        }
        if requirement.kind == RequirementKind::FilePath
            && self.key.kind != RequirementKind::FilePath
        {
            return Ok(false);
        }
        if matches!(
            requirement.kind,
            RequirementKind::Package | RequirementKind::Virtual
        ) && !matches!(
            self.key.kind,
            RequirementKind::Package | RequirementKind::Virtual
        ) {
            return Ok(false);
        }
        if requirement.ecosystem != Ecosystem::Any && requirement.ecosystem != self.key.ecosystem {
            return Ok(false);
        }
        if requirement.name != self.key.name {
            return Ok(false);
        }
        match &requirement.constraint {
            Some(constraint) => constraint.matches(self),
            None => Ok(true),
        }
    }
}

impl ProvidedCapability {
    /// 带跨生态策略的满足判断。
    ///
    /// 仅 soname 受策略影响：native provider 默认可以为所有生态兜底；非 native
    /// 跨生态只有在 `cross_ecosystem_soname` 开启时允许。包名/虚拟能力不变。
    pub fn satisfies_with_policy(
        &self,
        requirement: &Requirement,
        policy: &crate::provides::ProviderPolicy,
    ) -> Result<bool, String> {
        if requirement.kind == RequirementKind::Soname
            && requirement.ecosystem != Ecosystem::Any
            && requirement.ecosystem != self.key.ecosystem
        {
            if self.key.kind != RequirementKind::Soname || self.key.name != requirement.name {
                return Ok(false);
            }
            let allowed = (self.key.ecosystem == Ecosystem::Native && policy.native_baseline)
                || policy.cross_ecosystem_soname;
            if !allowed {
                return Ok(false);
            }
            return match &requirement.constraint {
                Some(constraint) => constraint.matches(self),
                None => Ok(true),
            };
        }
        self.satisfies(requirement)
    }
}

/// 版本比较入口：soname 按 ABI 整数；文件路径按字符串；包/虚拟能力按生态。
///
/// 兼容轨道分别实现 Debian（dpkg）、RPM（rpmvercmp）和 Arch（pacman vercmp）
/// 的版本语义；native `.xpkg` 继续使用 [`crate::capability::Version`] 的点分
/// 十进制比较。非法版本仍 fail-closed，错误信息带生态。
pub fn compare_versions(
    ecosystem: Ecosystem,
    kind: RequirementKind,
    left: &str,
    right: &str,
) -> Result<Ordering, String> {
    if kind == RequirementKind::Soname {
        let left =
            parse_abi(left).map_err(|error| format!("soname ABI 版本 `{left}` 非法: {error}"))?;
        let right =
            parse_abi(right).map_err(|error| format!("soname ABI 版本 `{right}` 非法: {error}"))?;
        return Ok(left.cmp(&right));
    }
    if kind == RequirementKind::FilePath {
        return Ok(left.cmp(right));
    }
    match ecosystem {
        Ecosystem::Native => compare_native_versions(left, right),
        Ecosystem::Deb => compare_debian_versions(left, right)
            .map_err(|error| format!("Debian 版本比较失败: {error}")),
        Ecosystem::Rpm => {
            compare_rpm_versions(left, right).map_err(|error| format!("RPM 版本比较失败: {error}"))
        }
        Ecosystem::Arch => compare_arch_versions(left, right)
            .map_err(|error| format!("Arch 版本比较失败: {error}")),
        Ecosystem::Any => Err("Any 生态的版本比较需要具体生态".to_string()),
    }
}

fn parse_abi(raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| format!("`{raw}` 不是整数 ABI 版本"))
}

/// native `.xpkg` 的点分十进制版本；不参与兼容轨道的三套语义。
fn compare_native_versions(left: &str, right: &str) -> Result<Ordering, String> {
    let left = crate::capability::Version::parse(left)
        .map_err(|error| format!("native 版本 `{left}` 非法: {error}"))?;
    let right = crate::capability::Version::parse(right)
        .map_err(|error| format!("native 版本 `{right}` 非法: {error}"))?;
    Ok(left.cmp(&right))
}

/// 解析 `[epoch:]rest`；epoch 缺省为 0，非法 epoch 直接报错。
fn split_version_epoch(raw: &str) -> Result<(u64, &str), String> {
    let Some((epoch, rest)) = raw.split_once(':') else {
        return Ok((0, raw));
    };
    if epoch.is_empty() {
        return Err(format!("版本 `{raw}` 的 epoch 为空"));
    }
    let epoch = epoch
        .parse::<u64>()
        .map_err(|_| format!("版本 `{raw}` 的 epoch `{epoch}` 不是非负整数"))?;
    Ok((epoch, rest))
}

/// 拆出的 Debian 版本：epoch、upstream、revision（缺省为空串）。
struct ParsedDebianVersion<'a> {
    epoch: u64,
    upstream: &'a str,
    revision: &'a str,
}

fn parse_debian_version(raw: &str) -> Result<ParsedDebianVersion<'_>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Debian 版本不能为空".to_string());
    }
    let (epoch, rest) = split_version_epoch(raw)?;
    let (upstream, revision) = match rest.rsplit_once('-') {
        Some((upstream, revision)) => (upstream, revision),
        None => (rest, ""),
    };
    if upstream.is_empty() {
        return Err(format!("Debian 版本 `{raw}` 缺少 upstream 部分"));
    }
    Ok(ParsedDebianVersion {
        epoch,
        upstream,
        revision,
    })
}

/// Debian 版本比较：epoch 整数，upstream 与 revision 用 dpkg 的 verrevcmp。
fn compare_debian_versions(left: &str, right: &str) -> Result<Ordering, String> {
    let left = parse_debian_version(left)?;
    let right = parse_debian_version(right)?;
    Ok(left
        .epoch
        .cmp(&right.epoch)
        .then_with(|| deb_verrevcmp(left.upstream.as_bytes(), right.upstream.as_bytes()))
        .then_with(|| deb_verrevcmp(left.revision.as_bytes(), right.revision.as_bytes())))
}

/// dpkg 的字符权重：`~` 最小，数字 0，字母按 ASCII，其余字符 +256。
fn deb_order(byte: u8) -> i32 {
    if byte == b'~' {
        -1
    } else if byte.is_ascii_digit() {
        0
    } else if byte.is_ascii_alphabetic() {
        i32::from(byte)
    } else {
        i32::from(byte) + 256
    }
}

/// dpkg `verrevcmp`：非数字段逐字节、数字段按数值比较，`~` 低于空串。
fn deb_verrevcmp(left: &[u8], right: &[u8]) -> Ordering {
    let (mut left_index, mut right_index) = (0, 0);
    while left_index < left.len() || right_index < right.len() {
        while (left_index < left.len() && !left[left_index].is_ascii_digit())
            || (right_index < right.len() && !right[right_index].is_ascii_digit())
        {
            let left_order = if left_index < left.len() {
                deb_order(left[left_index])
            } else {
                0
            };
            let right_order = if right_index < right.len() {
                deb_order(right[right_index])
            } else {
                0
            };
            if left_order != right_order {
                return left_order.cmp(&right_order);
            }
            if left_index < left.len() && !left[left_index].is_ascii_digit() {
                left_index += 1;
            }
            if right_index < right.len() && !right[right_index].is_ascii_digit() {
                right_index += 1;
            }
        }

        while left_index < left.len() && left[left_index] == b'0' {
            left_index += 1;
        }
        while right_index < right.len() && right[right_index] == b'0' {
            right_index += 1;
        }

        let mut first_difference = 0i32;
        while left_index < left.len()
            && right_index < right.len()
            && left[left_index].is_ascii_digit()
            && right[right_index].is_ascii_digit()
        {
            if first_difference == 0 {
                first_difference = i32::from(left[left_index]) - i32::from(right[right_index]);
            }
            left_index += 1;
            right_index += 1;
        }
        if left_index < left.len() && left[left_index].is_ascii_digit() {
            return Ordering::Greater;
        }
        if right_index < right.len() && right[right_index].is_ascii_digit() {
            return Ordering::Less;
        }
        match first_difference.cmp(&0) {
            Ordering::Equal => {}
            ordering => return ordering,
        }
    }
    Ordering::Equal
}

/// 拆出的 RPM 版本：epoch、version、release（缺省为空串）。
struct ParsedRpmVersion<'a> {
    epoch: u64,
    version: &'a str,
    release: &'a str,
}

fn parse_rpm_version(raw: &str) -> Result<ParsedRpmVersion<'_>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("RPM 版本不能为空".to_string());
    }
    let (epoch, rest) = split_version_epoch(raw)?;
    let (version, release) = match rest.rsplit_once('-') {
        Some((version, release)) => (version, release),
        None => (rest, ""),
    };
    if version.is_empty() {
        return Err(format!("RPM 版本 `{raw}` 缺少 version 部分"));
    }
    Ok(ParsedRpmVersion {
        epoch,
        version,
        release,
    })
}

/// RPM 版本比较：epoch 整数，version 与 release 用 rpmvercmp。
fn compare_rpm_versions(left: &str, right: &str) -> Result<Ordering, String> {
    let left = parse_rpm_version(left)?;
    let right = parse_rpm_version(right)?;
    Ok(left
        .epoch
        .cmp(&right.epoch)
        .then_with(|| rpm_style_vercmp(left.version, right.version, true, true))
        .then_with(|| rpm_style_vercmp(left.release, right.release, true, true)))
}

/// 拆出的 Arch 版本：epoch、pkgver、pkgrel（缺省为空串）。
struct ParsedArchVersion<'a> {
    epoch: u64,
    pkgver: &'a str,
    pkgrel: &'a str,
}

fn parse_arch_version(raw: &str) -> Result<ParsedArchVersion<'_>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("Arch 版本不能为空".to_string());
    }
    let (epoch, rest) = split_version_epoch(raw)?;
    let (pkgver, pkgrel) = match rest.rsplit_once('-') {
        Some((pkgver, pkgrel)) => (pkgver, pkgrel),
        None => (rest, ""),
    };
    if pkgver.is_empty() {
        return Err(format!("Arch 版本 `{raw}` 缺少 pkgver 部分"));
    }
    Ok(ParsedArchVersion {
        epoch,
        pkgver,
        pkgrel,
    })
}

/// Arch 版本比较：epoch 整数，pkgver/pkgrel 用 pacman 的段比较。
///
/// pacman 的 vercmp 沿用 rpmvercmp 的字母/数字段规则，但 `~` 和 `^` 都只
/// 当作普通分隔符跳过（以系统 `vercmp` 为准）；这里通过 `tilde = false,
/// caret = false` 复用同一段比较器。
///
/// `vercmp` 只有在两侧都有 pkgrel 时才比较 pkgrel；任一侧缺省则忽略它，
/// 因此 `1.0 == 1.0-1`。
fn compare_arch_versions(left: &str, right: &str) -> Result<Ordering, String> {
    let left = parse_arch_version(left)?;
    let right = parse_arch_version(right)?;
    let ordering = left
        .epoch
        .cmp(&right.epoch)
        .then_with(|| rpm_style_vercmp(left.pkgver, right.pkgver, false, false));
    if ordering != Ordering::Equal {
        return Ok(ordering);
    }
    if left.pkgrel.is_empty() || right.pkgrel.is_empty() {
        return Ok(Ordering::Equal);
    }
    Ok(rpm_style_vercmp(left.pkgrel, right.pkgrel, false, false))
}

fn is_rpm_alnum(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
}

/// rpmvercmp / pacman vercmp 的段比较核心。
///
/// 字母段按 ASCII 比较，数字段按数值比较；`~` 低于空串，`^` 在 RPM 中
/// 高于空串但低于其他字符。Arch 关闭 `tilde`/`caret`，把它们当普通分隔符。
fn rpm_style_vercmp(left: &str, right: &str, tilde: bool, caret: bool) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    let left = left.as_bytes();
    let right = right.as_bytes();
    let (mut left_index, mut right_index) = (0, 0);

    loop {
        while left_index < left.len()
            && !is_rpm_alnum(left[left_index])
            && !(tilde && left[left_index] == b'~')
            && !(caret && left[left_index] == b'^')
        {
            left_index += 1;
        }
        while right_index < right.len()
            && !is_rpm_alnum(right[right_index])
            && !(tilde && right[right_index] == b'~')
            && !(caret && right[right_index] == b'^')
        {
            right_index += 1;
        }

        if left_index >= left.len() && right_index >= right.len() {
            return Ordering::Equal;
        }

        // `~` 低于空串，也低于其他所有字符；Arch 不启用该规则。
        if tilde
            && ((left_index < left.len() && left[left_index] == b'~')
                || (right_index < right.len() && right[right_index] == b'~'))
        {
            let left_tilde = left_index < left.len() && left[left_index] == b'~';
            let right_tilde = right_index < right.len() && right[right_index] == b'~';
            if !left_tilde {
                return Ordering::Greater;
            }
            if !right_tilde {
                return Ordering::Less;
            }
            left_index += 1;
            right_index += 1;
            continue;
        }

        // `^` 高于空串，但低于其他字符；仅在 RPM 语义下启用。
        if caret
            && ((left_index < left.len() && left[left_index] == b'^')
                || (right_index < right.len() && right[right_index] == b'^'))
        {
            if left_index >= left.len() {
                return Ordering::Less;
            }
            if right_index >= right.len() {
                return Ordering::Greater;
            }
            let left_caret = left[left_index] == b'^';
            let right_caret = right[right_index] == b'^';
            if !left_caret {
                return Ordering::Greater;
            }
            if !right_caret {
                return Ordering::Less;
            }
            left_index += 1;
            right_index += 1;
            continue;
        }

        if left_index >= left.len() || right_index >= right.len() {
            break;
        }

        let left_start = left_index;
        let right_start = right_index;
        let numeric = left[left_index].is_ascii_digit();
        if numeric {
            while left_index < left.len() && left[left_index].is_ascii_digit() {
                left_index += 1;
            }
            while right_index < right.len() && right[right_index].is_ascii_digit() {
                right_index += 1;
            }
        } else {
            while left_index < left.len() && left[left_index].is_ascii_alphabetic() {
                left_index += 1;
            }
            while right_index < right.len() && right[right_index].is_ascii_alphabetic() {
                right_index += 1;
            }
        }

        if left_start == left_index {
            return Ordering::Less;
        }
        if right_start == right_index {
            return if numeric {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        let left_segment = &left[left_start..left_index];
        let right_segment = &right[right_start..right_index];
        let ordering = if numeric {
            let left_digits = trim_leading_zeros(left_segment);
            let right_digits = trim_leading_zeros(right_segment);
            left_digits
                .len()
                .cmp(&right_digits.len())
                .then_with(|| left_digits.cmp(right_digits))
        } else {
            left_segment.cmp(right_segment)
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }

    match (left_index < left.len(), right_index < right.len()) {
        (false, false) => Ordering::Equal,
        (false, true) => Ordering::Less,
        (true, false) => Ordering::Greater,
        // 循环只在至少一侧结束时退出；两侧都有剩余字符的分支不会到达。
        (true, true) => Ordering::Equal,
    }
}

fn trim_leading_zeros(bytes: &[u8]) -> &[u8] {
    let mut index = 0;
    while index < bytes.len() && bytes[index] == b'0' {
        index += 1;
    }
    &bytes[index..]
}

/// 一条提供能力的“规格”，尚未绑定 provider/path。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvidedSpec {
    pub kind: RequirementKind,
    pub name: String,
    pub version: Option<VersionKey>,
}

impl ProvidedSpec {
    fn new(kind: RequirementKind, name: String, version: Option<String>) -> Self {
        Self {
            kind,
            name,
            version: version.map(|raw| VersionKey {
                ecosystem: Ecosystem::Any,
                raw,
            }),
        }
    }
}

/// `Any` 需求的提供者优先级：native > arch > rpm > deb。
///
/// 具体生态的需求返回 0，调用方无需区分。
pub fn sort_ecosystems(requirement: Ecosystem, provider: Ecosystem) -> usize {
    if requirement != Ecosystem::Any {
        return 0;
    }
    match provider {
        Ecosystem::Native => 0,
        Ecosystem::Arch => 1,
        Ecosystem::Rpm => 2,
        Ecosystem::Deb => 3,
        Ecosystem::Any => 4,
    }
}

/// 判断一个名字是否看起来像 soname。
pub fn looks_like_soname(name: &str) -> bool {
    name.contains(".so")
}

/// 从 soname 名称中提取 ABI 版本：`libfoo.so.1` -> `1`，`libfoo.so` -> None。
pub fn soname_abi_from_name(name: &str) -> Option<String> {
    let (_, suffix) = name.rsplit_once(".so")?;
    let suffix = suffix.strip_prefix('.')?;
    let first = suffix.split('.').next()?;
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

/// Arch `.PKGINFO` 的 `depend` / `provides` 值。
pub fn parse_arch_requirement(input: &str) -> Result<Requirement, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Arch 依赖为空".to_string());
    }
    let (name, constraint) = split_arch_constraint(input)?;
    let is_soname = looks_like_soname(&name);
    let constraint = constraint.map(|constraint| VersionConstraint {
        op: constraint.op,
        raw: if is_soname {
            abi_from_arch_version(&constraint.raw)
        } else {
            constraint.raw
        },
    });
    let kind = if is_soname {
        RequirementKind::Soname
    } else {
        RequirementKind::Package
    };
    Ok(Requirement::new(Ecosystem::Arch, kind, name, constraint))
}

/// 解析 Arch `provides` 条目。
pub fn parse_arch_provide(input: &str) -> Result<ProvidedSpec, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Arch provides 条目为空".to_string());
    }
    let (name, version) = split_arch_constraint(input)?;
    if looks_like_soname(&name) {
        let abi = version
            .as_ref()
            .map(|constraint| abi_from_arch_version(&constraint.raw))
            .or_else(|| soname_abi_from_name(&name));
        return Ok(ProvidedSpec::new(RequirementKind::Soname, name, abi));
    }
    Ok(ProvidedSpec::new(
        RequirementKind::Package,
        name,
        version.map(|constraint| constraint.raw),
    ))
}

/// Arch 的 `1-64` 中 `-64` 是架构位宽，不进入 ABI 版本。
fn abi_from_arch_version(raw: &str) -> String {
    raw.split_once('-').map_or(raw, |(abi, _)| abi).to_string()
}

fn split_arch_constraint(input: &str) -> Result<(String, Option<VersionConstraint>), String> {
    let positions = ["<=", ">=", "=", "<", ">"]
        .iter()
        .filter_map(|operator| input.find(operator).map(|index| (index, *operator)))
        .min_by_key(|(index, _)| *index);
    let Some((index, operator)) = positions else {
        return Ok((input.to_string(), None));
    };
    let name = input[..index].trim();
    let raw = input[index + operator.len()..].trim();
    if name.is_empty() {
        return Err(format!("Arch 依赖 `{input}` 缺少名称"));
    }
    if raw.is_empty() {
        return Err(format!("Arch 依赖 `{input}` 缺少版本"));
    }
    Ok((
        name.to_string(),
        Some(VersionConstraint {
            op: parse_operator(operator)?,
            raw: raw.to_string(),
        }),
    ))
}

/// RPM 的 Requires 条目；rpmlib 返回 None。
pub fn parse_rpm_requirement(input: &str) -> Result<Option<Requirement>, String> {
    let Some(entry) = parse_rpm_entry(input)? else {
        return Ok(None);
    };
    Ok(Some(Requirement::new(
        Ecosystem::Rpm,
        entry.kind,
        entry.name,
        entry.constraint,
    )))
}

/// RPM 的 Provides 条目；rpmlib 返回 None。
pub fn parse_rpm_provide(input: &str) -> Result<Option<ProvidedSpec>, String> {
    let Some(entry) = parse_rpm_entry(input)? else {
        return Ok(None);
    };
    let version = if entry.kind == RequirementKind::Soname {
        entry
            .constraint
            .map(|constraint| constraint.raw)
            .or_else(|| soname_abi_from_name(&entry.name))
    } else {
        entry.constraint.map(|constraint| constraint.raw)
    };
    Ok(Some(ProvidedSpec::new(entry.kind, entry.name, version)))
}

/// RPM 条目的中间表示，保留版本操作符。
struct RpmEntry {
    kind: RequirementKind,
    name: String,
    constraint: Option<VersionConstraint>,
}

fn parse_rpm_entry(input: &str) -> Result<Option<RpmEntry>, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("RPM 能力为空".to_string());
    }
    if input.starts_with("rpmlib(") {
        return Ok(None);
    }
    if is_rich_dependency(input) {
        return Err(format!(
            "不支持 RPM rich dependency `{input}`；M1 只支持简单依赖"
        ));
    }
    if input.starts_with('/') {
        return Ok(Some(RpmEntry {
            kind: RequirementKind::FilePath,
            name: input.to_string(),
            constraint: None,
        }));
    }

    let (name, constraint) = split_rpm_constraint(input)?;
    if let Some(soname) = rpm_soname(&name) {
        // soname 的 ABI 版本来自名字本身；条目里即使带比较也保留。
        return Ok(Some(RpmEntry {
            kind: RequirementKind::Soname,
            name: soname,
            constraint,
        }));
    }
    let kind = if name.contains('(') {
        RequirementKind::Virtual
    } else {
        RequirementKind::Package
    };
    Ok(Some(RpmEntry {
        kind,
        name,
        constraint,
    }))
}

fn is_rich_dependency(input: &str) -> bool {
    if input.starts_with('(') {
        return true;
    }
    let lowered = input.to_ascii_lowercase();
    [" or ", " if ", " unless ", " with ", " without "]
        .iter()
        .any(|token| lowered.contains(token))
}

fn split_rpm_constraint(input: &str) -> Result<(String, Option<VersionConstraint>), String> {
    let positions = ["<=", ">=", "=", "<", ">"]
        .iter()
        .filter_map(|operator| input.find(operator).map(|index| (index, *operator)))
        .min_by_key(|(index, _)| *index);
    let Some((index, operator)) = positions else {
        return Ok((input.trim().to_string(), None));
    };
    let name = input[..index].trim().to_string();
    let raw = input[index + operator.len()..].trim().to_string();
    if name.is_empty() {
        return Err(format!("RPM 能力 `{input}` 缺少名称"));
    }
    if raw.is_empty() {
        return Err(format!("RPM 能力 `{input}` 缺少版本"));
    }
    Ok((
        name,
        Some(VersionConstraint {
            op: parse_operator(operator)?,
            raw,
        }),
    ))
}

fn rpm_soname(name: &str) -> Option<String> {
    let core = name.split_once('(').map_or(name, |(prefix, _)| prefix);
    if looks_like_soname(core) {
        Some(core.to_string())
    } else {
        None
    }
}

/// Debian 的 Depends/Pre-Depends：逗号是 AND，`|` 是 OR。
pub fn parse_deb_requirements(field: &str) -> Result<Vec<Requirement>, String> {
    let mut requirements = Vec::new();
    for group in field.split(',') {
        let group = group.trim();
        if group.is_empty() {
            continue;
        }
        let mut alternatives = Vec::new();
        for alternative in group.split('|') {
            alternatives.push(parse_deb_requirement_single(alternative.trim())?);
        }
        let mut first = alternatives.remove(0);
        first.alternatives = alternatives;
        requirements.push(first);
    }
    Ok(requirements)
}

fn parse_deb_requirement_single(input: &str) -> Result<Requirement, String> {
    if input.is_empty() {
        return Err("Debian 依赖为空".to_string());
    }
    let (name, constraint) = if let Some(open) = input.find('(') {
        let Some(close) = input[open..].find(')').map(|offset| open + offset) else {
            return Err(format!("Debian 依赖 `{input}` 括号不完整"));
        };
        let name = input[..open].trim();
        let version_text = input[open + 1..close].trim();
        let extra = input[close + 1..].trim();
        if !extra.is_empty() {
            return Err(format!("Debian 依赖 `{input}` 含无法解析的尾部 `{extra}`"));
        }
        let constraint = parse_deb_constraint(version_text)?;
        (name, Some(constraint))
    } else {
        (input.trim(), None)
    };
    let name = strip_debian_arch(name);
    if name.is_empty() {
        return Err(format!("Debian 依赖 `{input}` 缺少包名"));
    }
    Ok(Requirement::new(
        Ecosystem::Deb,
        RequirementKind::Package,
        name,
        constraint,
    ))
}

fn parse_deb_constraint(input: &str) -> Result<VersionConstraint, String> {
    let input = input.trim();
    let operators = [">>", "<<", ">=", "<=", "=", ">", "<"];
    let Some(operator) = operators
        .iter()
        .find(|operator| input.starts_with(**operator))
    else {
        return Err(format!("Debian 版本约束 `{input}` 缺少操作符"));
    };
    let raw = input[operator.len()..].trim();
    if raw.is_empty() {
        return Err(format!("Debian 版本约束 `{input}` 缺少版本"));
    }
    Ok(VersionConstraint {
        op: parse_operator(operator)?,
        raw: raw.to_string(),
    })
}

/// 剥掉 Debian 架构限定符（`:any`、`:native`、`:amd64` 等）。
pub fn strip_debian_arch(name: &str) -> String {
    name.split_once(':')
        .map_or(name, |(base, _)| base)
        .trim()
        .to_string()
}

/// Debian 的 Provides：逗号分隔的虚拟包，不支持 `|`。
pub fn parse_deb_provides(field: &str) -> Result<Vec<ProvidedSpec>, String> {
    let mut provides = Vec::new();
    for entry in field.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        if entry.contains('|') {
            return Err(format!("Debian Provides `{entry}` 不允许使用 `|`"));
        }
        let requirement = parse_deb_requirement_single(entry)?;
        provides.push(ProvidedSpec::new(
            RequirementKind::Virtual,
            requirement.name,
            requirement.constraint.map(|constraint| constraint.raw),
        ));
    }
    Ok(provides)
}

/// 解析别名目标，例如 `deb:openssl >= 3.0` 或 `glibc >= 2.44`（默认 Any）。
pub fn parse_alias_target(input: &str) -> Result<Requirement, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("别名目标为空".to_string());
    }
    let (ecosystem, rest) = match input.split_once(':') {
        Some((prefix, rest)) => match Ecosystem::parse(prefix) {
            Ok(ecosystem) => (ecosystem, rest.trim()),
            Err(_) => (Ecosystem::Any, input),
        },
        None => (Ecosystem::Any, input),
    };
    if looks_like_soname(rest) {
        return Err(format!(
            "别名目标 `{input}` 是 soname；soname 必须由 provides 提供，不能写进别名表"
        ));
    }
    let (name, constraint) = split_package_constraint(rest)?;
    if name.is_empty() {
        return Err(format!("别名目标 `{input}` 缺少包名"));
    }
    Ok(Requirement::new(
        ecosystem,
        RequirementKind::Package,
        name,
        constraint,
    ))
}

/// 校验别名 key：只允许包名/虚拟名，不允许 soname。
pub fn validate_alias_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("别名 key 为空".to_string());
    }
    if looks_like_soname(key) {
        return Err(format!(
            "别名 key `{key}` 是 soname；soname 必须由 provides 提供，不能写进别名表"
        ));
    }
    if key
        .chars()
        .any(|character| character.is_whitespace() || matches!(character, '<' | '>' | '='))
    {
        return Err(format!("别名 key `{key}` 不能包含空白或版本操作符"));
    }
    Ok(())
}

fn split_package_constraint(input: &str) -> Result<(String, Option<VersionConstraint>), String> {
    let positions = ["<=", ">=", "=", "<", ">"]
        .iter()
        .filter_map(|operator| input.find(operator).map(|index| (index, *operator)))
        .min_by_key(|(index, _)| *index);
    let Some((index, operator)) = positions else {
        return Ok((input.trim().to_string(), None));
    };
    let name = input[..index].trim().to_string();
    let raw = input[index + operator.len()..].trim().to_string();
    if name.is_empty() {
        return Err(format!("能力 `{input}` 缺少名称"));
    }
    if raw.is_empty() {
        return Err(format!("能力 `{input}` 缺少版本"));
    }
    Ok((
        name,
        Some(VersionConstraint {
            op: parse_operator(operator)?,
            raw,
        }),
    ))
}

fn parse_operator(operator: &str) -> Result<ConstraintOp, String> {
    match operator {
        "=" => Ok(ConstraintOp::Equal),
        ">" | ">>" => Ok(ConstraintOp::Greater),
        ">=" => Ok(ConstraintOp::GreaterOrEqual),
        "<" | "<<" => Ok(ConstraintOp::Less),
        "<=" => Ok(ConstraintOp::LessOrEqual),
        other => Err(format!("未知版本操作符 `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arch_requirement_keeps_soname_and_abi() {
        let requirement = parse_arch_requirement("libfoo.so=1-64").unwrap();
        assert_eq!(requirement.kind, RequirementKind::Soname);
        assert_eq!(requirement.name, "libfoo.so");
        assert_eq!(requirement.constraint.unwrap().raw, "1");

        let package = parse_arch_requirement("glibc>=2.44").unwrap();
        assert_eq!(package.kind, RequirementKind::Package);
        assert_eq!(package.name, "glibc");
        assert_eq!(package.constraint.unwrap().raw, "2.44");
    }

    #[test]
    fn arch_provide_parses_soname_and_package() {
        let soname = parse_arch_provide("libfoo.so=1-64").unwrap();
        assert_eq!(soname.kind, RequirementKind::Soname);
        assert_eq!(soname.version.unwrap().raw, "1");

        let package = parse_arch_provide("foo=2.0").unwrap();
        assert_eq!(package.kind, RequirementKind::Package);
        assert_eq!(package.version.unwrap().raw, "2.0");
    }

    #[test]
    fn rpm_requirement_classifies_soname_virtual_and_file() {
        let soname = parse_rpm_requirement("libssl.so.3()(64bit)")
            .unwrap()
            .unwrap();
        assert_eq!(soname.kind, RequirementKind::Soname);
        assert_eq!(soname.name, "libssl.so.3");

        let virtual_pkg = parse_rpm_requirement("pkgconfig(zlib) >= 1.2")
            .unwrap()
            .unwrap();
        assert_eq!(virtual_pkg.kind, RequirementKind::Virtual);
        assert_eq!(virtual_pkg.name, "pkgconfig(zlib)");

        let path = parse_rpm_requirement("/usr/bin/sh").unwrap().unwrap();
        assert_eq!(path.kind, RequirementKind::FilePath);

        assert!(parse_rpm_requirement("rpmlib(CompressedFileNames) <= 3.0")
            .unwrap()
            .is_none());
    }

    #[test]
    fn rpm_rich_dependency_fails_closed() {
        for input in ["(foo or bar)", "foo if bar", "foo unless bar"] {
            assert!(parse_rpm_requirement(input).is_err(), "{input}");
        }
    }

    #[test]
    fn deb_alternatives_and_arch_qualifiers() {
        let requirements = parse_deb_requirements("a (>= 1), b:any | c:amd64, d (<< 2)").unwrap();
        assert_eq!(requirements.len(), 3);
        assert_eq!(requirements[0].name, "a");
        assert_eq!(
            requirements[0].constraint.as_ref().unwrap().op,
            ConstraintOp::GreaterOrEqual
        );
        assert_eq!(requirements[1].name, "b");
        assert_eq!(requirements[1].alternatives.len(), 1);
        assert_eq!(requirements[1].alternatives[0].name, "c");
        assert_eq!(
            requirements[2].constraint.as_ref().unwrap().op,
            ConstraintOp::Less
        );
    }

    #[test]
    fn deb_provides_are_virtual() {
        let provides = parse_deb_provides("foo (= 1.0), bar").unwrap();
        assert_eq!(provides.len(), 2);
        assert_eq!(provides[0].kind, RequirementKind::Virtual);
        assert_eq!(provides[0].version.as_ref().unwrap().raw, "1.0");
    }

    #[test]
    fn alias_targets_allow_prefix_and_reject_sonames() {
        let target = parse_alias_target("deb:openssl >= 3.0").unwrap();
        assert_eq!(target.ecosystem, Ecosystem::Deb);
        assert_eq!(target.name, "openssl");
        assert!(parse_alias_target("libfoo.so=1").is_err());
        assert!(validate_alias_key("libfoo.so").is_err());
    }

    #[test]
    fn soname_abi_comes_from_name() {
        assert_eq!(soname_abi_from_name("libz.so.1").unwrap(), "1");
        assert_eq!(soname_abi_from_name("libz.so"), None);
    }

    #[test]
    fn package_version_compare_follows_ecosystem_semantics() {
        let compare = |ecosystem, left, right| {
            compare_versions(ecosystem, RequirementKind::Package, left, right).unwrap()
        };

        // Debian: epoch、upstream 的字母/数字段、revision、~、+。
        assert_eq!(compare(Ecosystem::Deb, "1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Deb, "1.0~~", "1.0~"), Ordering::Less);
        assert_eq!(
            compare(Ecosystem::Deb, "1.0-1~bpo", "1.0-1"),
            Ordering::Less
        );
        assert_eq!(compare(Ecosystem::Deb, "1:1.0", "2.0"), Ordering::Greater);
        assert_eq!(
            compare(Ecosystem::Deb, "1.0+dfsg1", "1.0"),
            Ordering::Greater
        );
        assert_eq!(compare(Ecosystem::Deb, "1.0a", "1.0b"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Deb, "1.0-1", "1.0"), Ordering::Greater);
        assert_eq!(compare(Ecosystem::Deb, "1.0-1", "1.0-2"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Deb, "1.0-01", "1.0-1"), Ordering::Equal);

        // RPM: epoch、~、^、字母/数字段、release。
        assert_eq!(compare(Ecosystem::Rpm, "1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(
            compare(Ecosystem::Rpm, "1.0^git1", "1.0"),
            Ordering::Greater
        );
        assert_eq!(compare(Ecosystem::Rpm, "1.0^git1", "1.0a"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Rpm, "1:1.0", "2.0"), Ordering::Greater);
        assert_eq!(compare(Ecosystem::Rpm, "1.0a", "1.0b"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Rpm, "1.0-1", "1.0"), Ordering::Greater);
        assert_eq!(compare(Ecosystem::Rpm, "1.0-1", "1.0-2"), Ordering::Less);

        // Arch: epoch、pkgver 的字母段、pkgrel。
        assert_eq!(compare(Ecosystem::Arch, "1:1.0", "2.0"), Ordering::Greater);
        assert_eq!(compare(Ecosystem::Arch, "1.0a", "1.0b"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Arch, "1.0", "1.0.1"), Ordering::Less);
        assert_eq!(compare(Ecosystem::Arch, "1.0-1", "1.0-2"), Ordering::Less);
        assert_eq!(
            compare(Ecosystem::Arch, "1.0~rc1", "1.0"),
            Ordering::Greater
        );

        // 非法形态仍 fail-closed，错误信息带生态。
        let error =
            compare_versions(Ecosystem::Deb, RequirementKind::Package, "", "1.0").unwrap_err();
        assert!(error.contains("Debian"), "{error}");
        let error =
            compare_versions(Ecosystem::Rpm, RequirementKind::Package, "x:1.0", "1.0").unwrap_err();
        assert!(error.contains("RPM"), "{error}");
        let error = compare_versions(Ecosystem::Arch, RequirementKind::Package, "1.0", "y:1.0")
            .unwrap_err();
        assert!(error.contains("Arch"), "{error}");
    }

    #[test]
    fn version_constraint_matches_provided_direction() {
        let provided = ProvidedCapability {
            key: CapabilityKey {
                ecosystem: Ecosystem::Deb,
                kind: RequirementKind::Package,
                name: "openssl".to_string(),
            },
            version: Some(VersionKey {
                ecosystem: Ecosystem::Deb,
                raw: "3.1".to_string(),
            }),
            provider: PackageId {
                ecosystem: Ecosystem::Deb,
                name: "openssl".to_string(),
            },
            path: None,
        };
        let greater = VersionConstraint {
            op: ConstraintOp::GreaterOrEqual,
            raw: "3.0".to_string(),
        };
        assert!(greater.matches(&provided).unwrap());
        let equal = VersionConstraint {
            op: ConstraintOp::Equal,
            raw: "2.0".to_string(),
        };
        assert!(!equal.matches(&provided).unwrap());

        let mut released = provided.clone();
        released.version = Some(VersionKey {
            ecosystem: Ecosystem::Deb,
            raw: "1.0-99".to_string(),
        });
        let no_release = VersionConstraint {
            op: ConstraintOp::Equal,
            raw: "1.0".to_string(),
        };
        assert!(!no_release.matches(&released).unwrap());
        let with_release = VersionConstraint {
            op: ConstraintOp::Equal,
            raw: "1.0-1".to_string(),
        };
        assert!(!with_release.matches(&released).unwrap());
        let exact_release = VersionConstraint {
            op: ConstraintOp::Equal,
            raw: "1.0-99".to_string(),
        };
        assert!(exact_release.matches(&released).unwrap());
    }

    #[test]
    fn soname_version_compare_is_numeric() {
        assert_eq!(
            compare_versions(Ecosystem::Arch, RequirementKind::Soname, "2", "10").unwrap(),
            Ordering::Less
        );
    }
}
