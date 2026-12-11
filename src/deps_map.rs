//! 按生态拆分的别名表。
//!
//! 配置文件是 `config/deps_map.toml`，只接受：
//! ```toml
//! [arch.aliases]
//! "glibc" = "any:glibc >= 2.44"
//! ```
//! 旧版 `[mappings]` 已在 M2E 移除；检测到它会直接报错，避免用户误以为
//! 映射仍在生效。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::ecosystem::{parse_alias_target, validate_alias_key, Ecosystem, Requirement};

/// 本模块使用的错误类型；当前统一用可读字符串。
pub type Error = String;

/// 缺失配置文件时自动生成的模板。
const TEMPLATE: &str = r#"# xrpkg 生态别名表
#
# 只允许 [arch.aliases] / [deb.aliases] / [rpm.aliases]。
# key 是包名/虚拟名（不能是 soname），值是 `生态:包名 约束`，省略生态前缀表示 any。
[arch.aliases]
"glibc" = "any:glibc >= 2.44"

[deb.aliases]
"libc6" = "any:glibc >= 2.44"
"libssl3" = "any:openssl >= 3.0"

[rpm.aliases]
"openssl-libs" = "any:openssl >= 3.0"
"glibc" = "any:glibc >= 2.44"
"rtld(GNU_HASH)" = "any:glibc >= 2.44"
"#;

/// 按生态拆分的别名表；只允许包名/虚拟名，不允许 soname。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AliasTable {
    arch: BTreeMap<String, Requirement>,
    deb: BTreeMap<String, Requirement>,
    rpm: BTreeMap<String, Requirement>,
}

impl AliasTable {
    /// 精确查询某个生态的别名。
    pub fn lookup(&self, ecosystem: Ecosystem, name: &str) -> Option<&Requirement> {
        let table = match ecosystem {
            Ecosystem::Arch => &self.arch,
            Ecosystem::Deb => &self.deb,
            Ecosystem::Rpm => &self.rpm,
            Ecosystem::Native | Ecosystem::Any => return None,
        };
        table.get(name)
    }

    /// 是否存在任何别名。
    pub fn is_empty(&self) -> bool {
        self.arch.is_empty() && self.deb.is_empty() && self.rpm.is_empty()
    }
}

/// 加载并查询按生态拆分的别名表。
#[derive(Debug, Default)]
pub struct DependencyMapper {
    aliases: AliasTable,
}

impl DependencyMapper {
    /// 从 TOML 文件加载别名；文件不存在时自动创建带示例的模板。
    ///
    /// 旧版 `[mappings]` 不再支持：检测到该表立即报错，不静默忽略。
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        if !path.exists() {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|error| {
                        format!("创建映射目录 `{}` 失败: {error}", parent.display())
                    })?;
                }
            }
            fs::write(path, TEMPLATE)
                .map_err(|error| format!("生成依赖映射模板 `{}` 失败: {error}", path.display()))?;
        }

        let text = fs::read_to_string(path)
            .map_err(|error| format!("读取依赖映射 `{}` 失败: {error}", path.display()))?;
        let document: MapDocument = toml::from_str(&text)
            .map_err(|error| format!("解析依赖映射 `{}` 失败: {error}", path.display()))?;
        if document.mappings.is_some() {
            return Err(
                "检测到 legacy [mappings]；该表已移除，请迁移到 [*.aliases] 并重新 sync"
                    .to_string(),
            );
        }
        Ok(Self {
            aliases: AliasTable {
                arch: parse_aliases("arch", document.arch.aliases)?,
                deb: parse_aliases("deb", document.deb.aliases)?,
                rpm: parse_aliases("rpm", document.rpm.aliases)?,
            },
        })
    }

    /// 查询某生态的别名目标。
    pub fn alias(&self, ecosystem: Ecosystem, name: &str) -> Option<&Requirement> {
        self.aliases.lookup(ecosystem, name)
    }

    /// 返回完整别名表，供依赖解析器借用。
    pub fn aliases(&self) -> &AliasTable {
        &self.aliases
    }
}

/// TOML 顶层结构；`mappings` 仅用于检测已移除的 legacy 表。
#[derive(Debug, Default, Deserialize)]
struct MapDocument {
    #[serde(default)]
    mappings: Option<toml::Value>,
    #[serde(default)]
    arch: AliasSection,
    #[serde(default)]
    deb: AliasSection,
    #[serde(default)]
    rpm: AliasSection,
}

#[derive(Debug, Default, Deserialize)]
struct AliasSection {
    #[serde(default)]
    aliases: BTreeMap<String, String>,
}

/// 解析并校验一个生态的别名表。
fn parse_aliases(
    ecosystem: &str,
    raw: BTreeMap<String, String>,
) -> Result<BTreeMap<String, Requirement>, Error> {
    let mut aliases = BTreeMap::new();
    for (key, target) in raw {
        validate_alias_key(&key).map_err(|error| format!("[{ecosystem}.aliases] {error}"))?;
        let requirement = parse_alias_target(&target)
            .map_err(|error| format!("[{ecosystem}.aliases] `{key}` 的目标非法: {error}"))?;
        aliases.insert(key, requirement);
    }
    Ok(aliases)
}

/// 配置文件路径辅助；当前项目根目录为 `config/deps_map.toml`。
pub fn default_config_path(project_root: &Path) -> PathBuf {
    project_root.join("config/deps_map.toml")
}
