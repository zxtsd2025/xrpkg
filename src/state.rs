//! 本地已安装状态数据库。
//!
//! 包身份是 `(ecosystem, name)`；同一包名可以同时存在于 native/arch/deb/rpm。
//! 记录包、文件清单、hooks 和 provides，并提供旧单主键数据库的事务迁移。

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::capability::Version;
use crate::ecosystem::{
    CapabilityKey, Ecosystem, PackageId, ProvidedCapability, RequirementKind, VersionKey,
};
use crate::hooks::HookScript;
use crate::solver::SelectedPackage;
use crate::ui;

/// 新数据库的完整 schema；用于新建库和身份迁移。
const SCHEMA: &str = "
    PRAGMA foreign_keys = ON;

    CREATE TABLE IF NOT EXISTS installed_packages (
        ecosystem    TEXT NOT NULL,
        name         TEXT NOT NULL,
        version      TEXT NOT NULL,
        version_raw  TEXT NOT NULL,
        installed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
        origin       TEXT NOT NULL DEFAULT 'native',
        PRIMARY KEY (ecosystem, name)
    );

    CREATE TABLE IF NOT EXISTS installed_files (
        ecosystem    TEXT NOT NULL,
        package_name TEXT NOT NULL,
        file_path    TEXT NOT NULL,
        PRIMARY KEY (ecosystem, package_name, file_path),
        FOREIGN KEY (ecosystem, package_name)
            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
    );

    CREATE TABLE IF NOT EXISTS installed_hooks (
        ecosystem    TEXT NOT NULL,
        package_name TEXT NOT NULL,
        phase        TEXT NOT NULL,
        script       BLOB NOT NULL,
        PRIMARY KEY (ecosystem, package_name, phase),
        FOREIGN KEY (ecosystem, package_name)
            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
    );

    CREATE TABLE IF NOT EXISTS installed_provides (
        ecosystem  TEXT NOT NULL,
        package    TEXT NOT NULL,
        kind       TEXT NOT NULL,
        name       TEXT NOT NULL,
        version    TEXT NOT NULL DEFAULT '',
        path       TEXT,
        PRIMARY KEY (ecosystem, package, kind, name, version),
        FOREIGN KEY (ecosystem, package)
            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
    );
";

/// 数据库中的一条已安装包记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledPackage {
    pub ecosystem: Ecosystem,
    pub name: String,
    /// 给 native 求解器使用的数字版本；外部包无法解析时回退为 0。
    pub version: Version,
    /// 数据库中的原始版本字符串，例如 Debian 的 `1.0-1`。
    pub version_raw: String,
    pub installed_at: String,
    /// 保留给显示/兼容；新代码以 ecosystem 为准。
    pub origin: String,
}

/// 数据库中的一条文件归属记录；用于一次构造文件路径索引。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledFile {
    pub ecosystem: Ecosystem,
    pub package: String,
    pub path: String,
}

/// 一次提交中的包记录和它的文件清单。
#[derive(Clone, Debug)]
pub struct PackageInstall {
    pub ecosystem: Ecosystem,
    pub package: SelectedPackage,
    pub version_raw: String,
    pub origin: String,
    pub files: Vec<String>,
    pub hooks: Vec<HookScript>,
    /// `Some` 表示本次已完整计算 provides；`None` 表示保留旧记录。
    pub provides: Option<Vec<ProvidedCapability>>,
}

/// 本地 SQLite 状态库。
pub struct LocalDb {
    connection: Connection,
}

impl LocalDb {
    /// 打开数据库并确保表存在；路径为 `:memory:` 时使用内存数据库。
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        if path != Path::new(":memory:") {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|error| {
                        format!("创建数据库目录 `{}` 失败: {error}", parent.display())
                    })?;
                }
            }
        }

        let connection = Connection::open(path)
            .map_err(|error| format!("打开数据库 `{}` 失败: {error}", path.display()))?;
        let mut db = Self { connection };
        db.init_schema()?;
        Ok(db)
    }

    /// 建立 schema；必要时把旧单主键数据库迁移为复合身份。
    fn init_schema(&mut self) -> Result<(), String> {
        self.connection
            .execute_batch(SCHEMA)
            .map_err(|error| format!("初始化数据库表失败: {error}"))?;
        self.ensure_origin_column()?;
        self.ensure_identity_schema()?;
        self.ensure_provides_version_not_null()
    }

    /// 读取某表的 (列名, notnull) 列表。
    fn table_columns(&self, table: &str) -> Result<Vec<(String, i64)>, String> {
        let mut statement = self
            .connection
            .prepare(&format!("PRAGMA table_info({table})"))
            .map_err(|error| format!("检查表 `{table}` 结构失败: {error}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)?))
            })
            .map_err(|error| format!("读取表 `{table}` 列失败: {error}"))?;
        let mut columns = Vec::new();
        for row in rows {
            columns.push(row.map_err(|error| format!("读取表 `{table}` 列失败: {error}"))?);
        }
        Ok(columns)
    }

    /// 旧数据库升级：installed_packages 缺少 origin 时补列。
    fn ensure_origin_column(&self) -> Result<(), String> {
        let columns = self.table_columns("installed_packages")?;
        if columns.iter().any(|(name, _)| name == "origin") {
            return Ok(());
        }
        self.connection
            .execute(
                "ALTER TABLE installed_packages ADD COLUMN origin TEXT NOT NULL DEFAULT 'native'",
                [],
            )
            .map_err(|error| format!("为 installed_packages 添加 origin 失败: {error}"))?;
        Ok(())
    }

    /// 旧数据库升级：把 (name) 主键迁移为 (ecosystem, name)。
    fn ensure_identity_schema(&mut self) -> Result<(), String> {
        let columns = self.table_columns("installed_packages")?;
        if columns.iter().any(|(name, _)| name == "ecosystem") {
            return Ok(());
        }
        self.migrate_identity_schema(&columns)
    }

    /// 在事务内重建四张表；外键在事务外关闭，提交前做 foreign_key_check。
    fn migrate_identity_schema(
        &mut self,
        old_package_columns: &[(String, i64)],
    ) -> Result<(), String> {
        let unknown: Vec<(String, String)> = {
            let mut statement = self
                .connection
                .prepare(
                    "SELECT name, origin FROM installed_packages
                     WHERE origin NOT IN ('native', 'arch', 'deb', 'rpm')",
                )
                .map_err(|error| format!("检查旧包 origin 失败: {error}"))?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| format!("查询旧包 origin 失败: {error}"))?;
            let mut values = Vec::new();
            for row in rows {
                values.push(row.map_err(|error| format!("读取旧包 origin 失败: {error}"))?);
            }
            values
        };
        if !unknown.is_empty() {
            let details = unknown
                .iter()
                .map(|(name, origin)| format!("{name} ({origin})"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(format!(
                "无法迁移 installed_packages：存在未知 origin 的包 {details}；旧库保持不变"
            ));
        }

        // provides 的孤儿记录无法建立外键，迁移时统计后丢弃；不能让整库迁移失败。
        let orphan_provides = self.count_orphan_provides()?;

        let has_version_raw = old_package_columns
            .iter()
            .any(|(name, _)| name == "version_raw");
        let version_raw_expr = if has_version_raw {
            "CASE WHEN version_raw IS NULL OR version_raw = '' THEN version ELSE version_raw END"
        } else {
            "version"
        };
        let old_file_columns = self.table_columns("installed_files")?;
        let file_column = if old_file_columns.iter().any(|(name, _)| name == "file_path") {
            "file_path"
        } else if old_file_columns.iter().any(|(name, _)| name == "path") {
            "path"
        } else {
            return Err("旧 installed_files 缺少 file_path/path 列，无法迁移".to_string());
        };

        // 重建所有表时必须暂时关闭外键；不能在事务内切换 PRAGMA。
        self.connection
            .execute_batch("PRAGMA foreign_keys = OFF")
            .map_err(|error| format!("关闭外键检查失败: {error}"))?;

        let result = (|| -> Result<(), String> {
            let transaction = self
                .connection
                .transaction()
                .map_err(|error| format!("开启身份迁移事务失败: {error}"))?;
            transaction
                .execute_batch(&format!(
                    "
                    DROP TABLE IF EXISTS installed_provides_old;
                    DROP TABLE IF EXISTS installed_hooks_old;
                    DROP TABLE IF EXISTS installed_files_old;
                    DROP TABLE IF EXISTS installed_packages_old;

                    ALTER TABLE installed_packages RENAME TO installed_packages_old;
                    ALTER TABLE installed_files RENAME TO installed_files_old;
                    ALTER TABLE installed_hooks RENAME TO installed_hooks_old;
                    ALTER TABLE installed_provides RENAME TO installed_provides_old;

                    CREATE TABLE installed_packages (
                        ecosystem    TEXT NOT NULL,
                        name         TEXT NOT NULL,
                        version      TEXT NOT NULL,
                        version_raw  TEXT NOT NULL,
                        installed_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
                        origin       TEXT NOT NULL DEFAULT 'native',
                        PRIMARY KEY (ecosystem, name)
                    );
                    CREATE TABLE installed_files (
                        ecosystem    TEXT NOT NULL,
                        package_name TEXT NOT NULL,
                        file_path    TEXT NOT NULL,
                        PRIMARY KEY (ecosystem, package_name, file_path),
                        FOREIGN KEY (ecosystem, package_name)
                            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
                    );
                    CREATE TABLE installed_hooks (
                        ecosystem    TEXT NOT NULL,
                        package_name TEXT NOT NULL,
                        phase        TEXT NOT NULL,
                        script       BLOB NOT NULL,
                        PRIMARY KEY (ecosystem, package_name, phase),
                        FOREIGN KEY (ecosystem, package_name)
                            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
                    );
                    CREATE TABLE installed_provides (
                        ecosystem  TEXT NOT NULL,
                        package    TEXT NOT NULL,
                        kind       TEXT NOT NULL,
                        name       TEXT NOT NULL,
                        version    TEXT NOT NULL DEFAULT '',
                        path       TEXT,
                        PRIMARY KEY (ecosystem, package, kind, name, version),
                        FOREIGN KEY (ecosystem, package)
                            REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
                    );

                    INSERT INTO installed_packages
                        (ecosystem, name, version, version_raw, installed_at, origin)
                    SELECT
                        CASE origin
                            WHEN 'native' THEN 'native'
                            WHEN 'arch' THEN 'arch'
                            WHEN 'deb' THEN 'deb'
                            WHEN 'rpm' THEN 'rpm'
                        END,
                        name, version, {version_raw_expr}, installed_at, origin
                    FROM installed_packages_old;
                    INSERT INTO installed_files
                        (ecosystem, package_name, file_path)
                    SELECT
                        CASE p.origin
                            WHEN 'native' THEN 'native'
                            WHEN 'arch' THEN 'arch'
                            WHEN 'deb' THEN 'deb'
                            WHEN 'rpm' THEN 'rpm'
                        END,
                        f.package_name, f.{file_column}
                    FROM installed_files_old f
                    JOIN installed_packages_old p ON p.name = f.package_name;
                    INSERT INTO installed_hooks
                        (ecosystem, package_name, phase, script)
                    SELECT
                        CASE p.origin
                            WHEN 'native' THEN 'native'
                            WHEN 'arch' THEN 'arch'
                            WHEN 'deb' THEN 'deb'
                            WHEN 'rpm' THEN 'rpm'
                        END,
                        h.package_name, h.phase, h.script
                    FROM installed_hooks_old h
                    JOIN installed_packages_old p ON p.name = h.package_name;
                    INSERT OR REPLACE INTO installed_provides
                        (ecosystem, package, kind, name, version, path)
                    SELECT
                        ip.ecosystem, ip.package, ip.kind, ip.name,
                        COALESCE(ip.version, ''), ip.path
                    FROM installed_provides_old ip
                    JOIN installed_packages_old p
                      ON p.name = ip.package AND ip.ecosystem = p.origin;

                    DROP TABLE installed_provides_old;
                    DROP TABLE installed_hooks_old;
                    DROP TABLE installed_files_old;
                    DROP TABLE installed_packages_old;
                    "
                ))
                .map_err(|error| format!("身份迁移 SQL 失败: {error}"))?;

            {
                let mut check = transaction
                    .prepare("PRAGMA foreign_key_check")
                    .map_err(|error| format!("准备 foreign_key_check 失败: {error}"))?;
                let violations = check
                    .query_map([], |_| Ok(()))
                    .map_err(|error| format!("执行 foreign_key_check 失败: {error}"))?
                    .count();
                if violations != 0 {
                    return Err(format!(
                        "身份迁移产生 {violations} 条外键违规，已回滚；旧库保持不变"
                    ));
                }
            }

            transaction
                .commit()
                .map_err(|error| format!("提交身份迁移事务失败: {error}"))
        })();

        let restore = self
            .connection
            .execute_batch("PRAGMA foreign_keys = ON")
            .map_err(|error| format!("恢复外键检查失败: {error}"));
        match (result, restore) {
            (Ok(()), Ok(())) => {
                if orphan_provides > 0 {
                    ui::warn(&ui::pick(
                        format!(
                            "身份迁移丢弃了 {orphan_provides} 条找不到所属包的 provides 孤儿记录"
                        ),
                        format!(
                            "Identity migration dropped {orphan_provides} orphan provides row(s) without an owning package"
                        ),
                    ));
                }
                Ok(())
            }
            (Err(error), _) => Err(error),
            (Ok(()), Err(error)) => Err(error),
        }
    }

    /// 统计旧 installed_provides 中找不到同名包的记录（迁移时丢弃）。
    fn count_orphan_provides(&self) -> Result<i64, String> {
        self.connection
            .query_row(
                "SELECT COUNT(*)
                 FROM installed_provides ip
                 LEFT JOIN installed_packages p
                   ON p.name = ip.package AND ip.ecosystem = p.origin
                 WHERE p.name IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(|error| format!("统计孤儿 provides 失败: {error}"))
    }

    /// 旧数据库升级：installed_provides.version 从可空改为 NOT NULL DEFAULT ''。
    fn ensure_provides_version_not_null(&mut self) -> Result<(), String> {
        let columns = self.table_columns("installed_provides")?;
        let Some((_, not_null)) = columns.iter().find(|(name, _)| name == "version") else {
            return Err("installed_provides 缺少 version 列".to_string());
        };
        if *not_null != 0 {
            return Ok(());
        }

        let transaction = self
            .connection
            .transaction()
            .map_err(|error| format!("开启 provides 迁移事务失败: {error}"))?;
        transaction
            .execute_batch(
                "
                DROP TABLE IF EXISTS installed_provides_old;
                ALTER TABLE installed_provides RENAME TO installed_provides_old;
                CREATE TABLE installed_provides (
                    ecosystem  TEXT NOT NULL,
                    package    TEXT NOT NULL,
                    kind       TEXT NOT NULL,
                    name       TEXT NOT NULL,
                    version    TEXT NOT NULL DEFAULT '',
                    path       TEXT,
                    PRIMARY KEY (ecosystem, package, kind, name, version),
                    FOREIGN KEY (ecosystem, package)
                        REFERENCES installed_packages(ecosystem, name) ON DELETE CASCADE
                );
                INSERT OR REPLACE INTO installed_provides
                    (ecosystem, package, kind, name, version, path)
                SELECT ecosystem, package, kind, name, COALESCE(version, ''), path
                FROM installed_provides_old;
                DROP TABLE installed_provides_old;
                ",
            )
            .map_err(|error| format!("迁移 installed_provides.version 失败: {error}"))?;
        transaction
            .commit()
            .map_err(|error| format!("提交 provides 迁移事务失败: {error}"))
    }

    /// 读取全部已安装包，按 (ecosystem, name) 排序。
    pub fn list_installed(&self) -> Result<Vec<InstalledPackage>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT ecosystem, name, version_raw, installed_at, origin
                 FROM installed_packages
                 ORDER BY ecosystem, name",
            )
            .map_err(|error| format!("准备查询已安装包失败: {error}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })
            .map_err(|error| format!("查询已安装包失败: {error}"))?;

        let mut installed = Vec::new();
        for row in rows {
            let (ecosystem, name, version_raw, installed_at, origin) =
                row.map_err(|error| format!("读取已安装包记录失败: {error}"))?;
            let ecosystem = parse_ecosystem(&ecosystem)?;
            let version = Version::parse(&version_raw)
                .unwrap_or_else(|_| Version::parse("0").expect("0 必定是合法版本"));
            installed.push(InstalledPackage {
                ecosystem,
                name,
                version,
                version_raw,
                installed_at,
                origin,
            });
        }
        Ok(installed)
    }

    /// 读取某个包记录的文件清单，按路径排序。
    pub fn list_files(
        &self,
        ecosystem: Ecosystem,
        package_name: &str,
    ) -> Result<Vec<String>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT file_path
                 FROM installed_files
                 WHERE ecosystem = ?1 AND package_name = ?2
                 ORDER BY file_path",
            )
            .map_err(|error| format!("准备查询文件清单失败: {error}"))?;
        let rows = statement
            .query_map(params![ecosystem.as_str(), package_name], |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| format!("查询文件清单失败: {error}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("读取文件清单失败: {error}"))
    }

    /// 一次返回所有已安装文件归属，供文件路径依赖索引预加载。
    ///
    /// 调用方应在每次依赖解析前调用一次，而不是对每条依赖查一次数据库。
    pub fn file_owners(&self) -> Result<Vec<InstalledFile>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT ecosystem, package_name, file_path
                 FROM installed_files
                 ORDER BY ecosystem, package_name, file_path",
            )
            .map_err(|error| format!("准备查询文件归属失败: {error}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| format!("查询文件归属失败: {error}"))?;
        let mut owners = Vec::new();
        for row in rows {
            let (ecosystem, package, path) =
                row.map_err(|error| format!("读取文件归属失败: {error}"))?;
            owners.push(InstalledFile {
                ecosystem: parse_ecosystem(&ecosystem)?,
                package,
                path,
            });
        }
        Ok(owners)
    }

    /// 判断某个 (ecosystem, name) 是否已安装。
    pub fn package_exists(&self, ecosystem: Ecosystem, package_name: &str) -> Result<bool, String> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM installed_packages
                 WHERE ecosystem = ?1 AND name = ?2",
                params![ecosystem.as_str(), package_name],
                |row| row.get(0),
            )
            .map_err(|error| format!("查询包 `{package_name}` 是否存在失败: {error}"))?;
        Ok(count > 0)
    }

    /// 判断某个文件路径是否仍被其他 (ecosystem, name) 引用。
    pub fn file_claimed_by_other(
        &self,
        ecosystem: Ecosystem,
        package_name: &str,
        file_path: &str,
    ) -> Result<bool, String> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*)
                 FROM installed_files
                 WHERE file_path = ?1
                   AND NOT (ecosystem = ?2 AND package_name = ?3)",
                params![file_path, ecosystem.as_str(), package_name],
                |row| row.get(0),
            )
            .map_err(|error| format!("查询文件 `{file_path}` 的其他属主失败: {error}"))?;
        Ok(count > 0)
    }

    /// 在一个事务里删除包的数据库记录及其文件清单。
    pub fn remove_package_records(
        &mut self,
        ecosystem: Ecosystem,
        package_name: &str,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .transaction()
            .map_err(|error| format!("开启卸载事务失败: {error}"))?;
        {
            let exists: i64 = transaction
                .query_row(
                    "SELECT COUNT(*) FROM installed_packages
                     WHERE ecosystem = ?1 AND name = ?2",
                    params![ecosystem.as_str(), package_name],
                    |row| row.get(0),
                )
                .map_err(|error| format!("查询待卸载包 `{package_name}` 失败: {error}"))?;
            if exists == 0 {
                return Err(format!("包 `{package_name}` 未安装"));
            }

            for table in ["installed_files", "installed_hooks", "installed_provides"] {
                let column = if table == "installed_provides" {
                    "package"
                } else {
                    "package_name"
                };
                transaction
                    .execute(
                        &format!("DELETE FROM {table} WHERE ecosystem = ?1 AND {column} = ?2"),
                        params![ecosystem.as_str(), package_name],
                    )
                    .map_err(|error| {
                        format!("删除包 `{package_name}` 的 {table} 记录失败: {error}")
                    })?;
            }
            transaction
                .execute(
                    "DELETE FROM installed_packages WHERE ecosystem = ?1 AND name = ?2",
                    params![ecosystem.as_str(), package_name],
                )
                .map_err(|error| format!("删除包 `{package_name}` 的记录失败: {error}"))?;
        }
        transaction
            .commit()
            .map_err(|error| format!("提交卸载事务失败: {error}"))
    }

    /// 读取某个包保存的生命周期脚本。
    pub fn list_hooks(
        &self,
        ecosystem: Ecosystem,
        package_name: &str,
    ) -> Result<Vec<HookScript>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT phase, script
                 FROM installed_hooks
                 WHERE ecosystem = ?1 AND package_name = ?2
                 ORDER BY phase",
            )
            .map_err(|error| format!("准备查询 hook 失败: {error}"))?;
        let rows = statement
            .query_map(params![ecosystem.as_str(), package_name], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .map_err(|error| format!("查询 hook 失败: {error}"))?;
        let mut hooks = Vec::new();
        for row in rows {
            let (phase, script) = row.map_err(|error| format!("读取 hook 记录失败: {error}"))?;
            hooks.push(HookScript { phase, script });
        }
        Ok(hooks)
    }

    /// 在一个事务里写入包、替换旧文件清单和 provides。
    pub fn commit(&mut self, installs: &[PackageInstall]) -> Result<(), String> {
        let transaction = self
            .connection
            .transaction()
            .map_err(|error| format!("开启数据库事务失败: {error}"))?;

        {
            let mut package_statement = transaction
                .prepare(
                    "INSERT INTO installed_packages
                        (ecosystem, name, version, version_raw, origin)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(ecosystem, name) DO UPDATE SET
                         version = excluded.version,
                         version_raw = excluded.version_raw,
                         origin = excluded.origin,
                         installed_at = excluded.installed_at",
                )
                .map_err(|error| format!("准备写入已安装包失败: {error}"))?;
            let mut delete_files_statement = transaction
                .prepare(
                    "DELETE FROM installed_files
                     WHERE ecosystem = ?1 AND package_name = ?2",
                )
                .map_err(|error| format!("准备删除旧文件清单失败: {error}"))?;
            let mut delete_hooks_statement = transaction
                .prepare(
                    "DELETE FROM installed_hooks
                     WHERE ecosystem = ?1 AND package_name = ?2",
                )
                .map_err(|error| format!("准备删除旧 hook 失败: {error}"))?;
            let mut delete_provides_statement = transaction
                .prepare(
                    "DELETE FROM installed_provides
                     WHERE ecosystem = ?1 AND package = ?2",
                )
                .map_err(|error| format!("准备删除旧 provides 失败: {error}"))?;
            let mut hook_statement = transaction
                .prepare(
                    "INSERT INTO installed_hooks
                        (ecosystem, package_name, phase, script)
                     VALUES (?1, ?2, ?3, ?4)",
                )
                .map_err(|error| format!("准备写入 hook 失败: {error}"))?;
            let mut file_statement = transaction
                .prepare(
                    "INSERT INTO installed_files
                        (ecosystem, package_name, file_path)
                     VALUES (?1, ?2, ?3)",
                )
                .map_err(|error| format!("准备写入文件清单失败: {error}"))?;
            let mut provide_statement = transaction
                .prepare(
                    "INSERT OR REPLACE INTO installed_provides
                        (ecosystem, package, kind, name, version, path)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|error| format!("准备写入 provides 失败: {error}"))?;

            for install in installs {
                let ecosystem = install.ecosystem.as_str();
                package_statement
                    .execute(params![
                        ecosystem,
                        &install.package.name,
                        &install.version_raw,
                        &install.version_raw,
                        &install.origin
                    ])
                    .map_err(|error| format!("写入包 `{}` 失败: {error}", install.package.name))?;

                delete_files_statement
                    .execute(params![ecosystem, &install.package.name])
                    .map_err(|error| {
                        format!(
                            "清理包 `{}` 的旧文件清单失败: {error}",
                            install.package.name
                        )
                    })?;
                delete_hooks_statement
                    .execute(params![ecosystem, &install.package.name])
                    .map_err(|error| {
                        format!("清理包 `{}` 的旧 hook 失败: {error}", install.package.name)
                    })?;

                for hook in &install.hooks {
                    hook_statement
                        .execute(params![
                            ecosystem,
                            &install.package.name,
                            &hook.phase,
                            &hook.script
                        ])
                        .map_err(|error| {
                            format!(
                                "写入包 `{}` 的 hook `{}` 失败: {error}",
                                install.package.name, hook.phase
                            )
                        })?;
                }
                for file in &install.files {
                    file_statement
                        .execute(params![ecosystem, &install.package.name, file])
                        .map_err(|error| {
                            format!(
                                "写入包 `{}` 的文件 `{file}` 失败: {error}",
                                install.package.name
                            )
                        })?;
                }

                if let Some(provides) = &install.provides {
                    delete_provides_statement
                        .execute(params![ecosystem, &install.package.name])
                        .map_err(|error| {
                            format!(
                                "清理包 `{}` 的旧 provides 失败: {error}",
                                install.package.name
                            )
                        })?;
                    for provided in provides {
                        let path = provided
                            .path
                            .as_ref()
                            .map(|path| path.to_string_lossy().replace('\\', "/"));
                        provide_statement
                            .execute(params![
                                ecosystem,
                                &install.package.name,
                                provided.key.kind.as_str(),
                                &provided.key.name,
                                provided
                                    .version
                                    .as_ref()
                                    .map_or("", |version| version.raw.as_str()),
                                path,
                            ])
                            .map_err(|error| {
                                format!(
                                    "写入包 `{}` 的 provide `{}:{}` 失败: {error}",
                                    install.package.name, provided.key.ecosystem, provided.key.name
                                )
                            })?;
                    }
                }
            }
        }

        transaction
            .commit()
            .map_err(|error| format!("提交数据库事务失败: {error}"))
    }

    /// 该包是否已有 provides 记录。
    pub fn package_has_provides(
        &self,
        ecosystem: Ecosystem,
        package: &str,
    ) -> Result<bool, String> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM installed_provides
                 WHERE ecosystem = ?1 AND package = ?2",
                params![ecosystem.as_str(), package],
                |row| row.get(0),
            )
            .map_err(|error| format!("查询包 `{package}` 的 provides 失败: {error}"))?;
        Ok(count > 0)
    }

    /// 该包是否已有 Soname provides。
    pub fn package_has_soname_provides(
        &self,
        ecosystem: Ecosystem,
        package: &str,
    ) -> Result<bool, String> {
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM installed_provides
                 WHERE ecosystem = ?1 AND package = ?2 AND kind = 'soname'",
                params![ecosystem.as_str(), package],
                |row| row.get(0),
            )
            .map_err(|error| format!("查询包 `{package}` 的 soname provides 失败: {error}"))?;
        Ok(count > 0)
    }

    /// 替换单个包的 provides（回填用）；不改包/文件/hook。
    pub fn replace_package_provides(
        &mut self,
        ecosystem: Ecosystem,
        package: &str,
        provides: &[ProvidedCapability],
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .transaction()
            .map_err(|error| format!("开启 provides 回填事务失败: {error}"))?;
        transaction
            .execute(
                "DELETE FROM installed_provides WHERE ecosystem = ?1 AND package = ?2",
                params![ecosystem.as_str(), package],
            )
            .map_err(|error| format!("清理包 `{package}` 的旧 provides 失败: {error}"))?;
        {
            let mut statement = transaction
                .prepare(
                    "INSERT OR REPLACE INTO installed_provides
                        (ecosystem, package, kind, name, version, path)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )
                .map_err(|error| format!("准备回填 provides 失败: {error}"))?;
            for provided in provides {
                let path = provided
                    .path
                    .as_ref()
                    .map(|path| path.to_string_lossy().replace('\\', "/"));
                statement
                    .execute(params![
                        ecosystem.as_str(),
                        package,
                        provided.key.kind.as_str(),
                        &provided.key.name,
                        provided
                            .version
                            .as_ref()
                            .map_or("", |version| version.raw.as_str()),
                        path,
                    ])
                    .map_err(|error| {
                        format!(
                            "回填包 `{package}` 的 provide `{}:{}` 失败: {error}",
                            provided.key.ecosystem, provided.key.name
                        )
                    })?;
            }
        }
        transaction
            .commit()
            .map_err(|error| format!("提交 provides 回填事务失败: {error}"))
    }

    /// 读取全部已安装 provides。
    pub fn list_provides(&self) -> Result<Vec<ProvidedCapability>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT ecosystem, package, kind, name, version, path
                 FROM installed_provides
                 ORDER BY ecosystem, package, kind, name, version",
            )
            .map_err(|error| format!("准备查询 provides 失败: {error}"))?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .map_err(|error| format!("查询 provides 失败: {error}"))?;

        let mut provides = Vec::new();
        for row in rows {
            let (ecosystem, package, kind, name, version, path) =
                row.map_err(|error| format!("读取 provide 记录失败: {error}"))?;
            let ecosystem = parse_ecosystem(&ecosystem)?;
            let kind = RequirementKind::parse(&kind)?;
            provides.push(ProvidedCapability {
                key: CapabilityKey {
                    ecosystem,
                    kind,
                    name,
                },
                version: version
                    .filter(|raw| !raw.is_empty())
                    .map(|raw| VersionKey { ecosystem, raw }),
                provider: PackageId {
                    ecosystem,
                    name: package,
                },
                path: path.map(PathBuf::from),
            });
        }
        Ok(provides)
    }
}

/// 严格解析四类已安装生态；Any 和未知值都不允许进入数据库。
fn parse_ecosystem(raw: &str) -> Result<Ecosystem, String> {
    match raw {
        "native" => Ok(Ecosystem::Native),
        "arch" => Ok(Ecosystem::Arch),
        "deb" => Ok(Ecosystem::Deb),
        "rpm" => Ok(Ecosystem::Rpm),
        other => Err(format!("数据库中未知生态 `{other}`")),
    }
}
