# 项目进度

## 已完成的里程碑 (Completed)
- [x] 阶段 1-19：基础 CLI、SQLite 状态库、依赖映射、GPG 签名、原生 `.xpkg` 格式、ABI 守门员、原子升级/降级。
- [x] 阶段 20-26：LFS 核心包构建（GCC、Glibc、Linux 6.7.4），并成功部署到物理 NVMe 分区（/dev/nvme0n1）。
- [x] 阶段 27：内核排雷（强制内置 ext4/NVMe 驱动，修复 PARTUUID 启动问题）。
- [x] 阶段 28：成功引导进入自建的 XROS beta1.0 系统。并使用兼容轨道白嫖了 Arch 的 systemd、NetworkManager、util-linux。
- [x] 阶段 28.5：在 XROS 内部成功运行 xrpkg 二进制。
- [x] 阶段 29.5、30、31、32：CLI 输出标准化与多语言、事务/元数据加固、生产可用性收尾、XFCE/Xorg 兼容安装。

## 当前架构环境
- **开发环境**：原生 Arch Linux（内核 `7.3.5-arch1-1`，x86_64）。项目最早在 WSL2 上开发，现已迁移；WSL/Windows 路径说明全部废弃。
- **目标系统**：XROS beta1.0（运行在 NVMe 硬盘 `/dev/nvme0n1` 上，已完美启动并拥有 root 权限）。
- **核心工具**：`xrpkg` 已在 XROS 内可用，但原生的系统包还很少，主要依赖兼容轨道（缝合 Arch 包）。

## CLI 输出标准化与多语言（阶段 29.5）
- 新增 `src/ui.rs`：集中管理语言、字符集、颜色、状态前缀、表格和帮助。
- 语言依据 `LC_ALL > LC_MESSAGES > LANG`；`zh*` + UTF-8 输出中文，其余输出英文；`zh*` 但终端不是 UTF-8 时回退 ASCII 英文，避免方块。
- `XRPKG_LANG=zh_CN.UTF-8|en_US.UTF-8` 可显式覆盖语言，`XRPKG_ASCII=1` 强制 ASCII 英文，`NO_COLOR=1` 禁用颜色。
- 统一前缀：`::` 阶段、`  ->` 步骤、`  [ok]` 成功、`warning:`、`error:`；不使用 Unicode 框线或 Emoji。
- 新增 `--help`/`-h`、`--version`/`-V`、`list` 命令；无参数时显示帮助，不再默认安装 demo 包。
- 安装计划、搜索、已安装包改用自动对齐表格；状态变更后不再倾倒整个数据库，只打印事务摘要，完整列表用 `xrpkg list`。
- 端到端测试覆盖中文、英文、非 UTF-8 回退、显式覆盖、ASCII 覆盖、空参数帮助和版本输出；当前 32 个测试目标、174 个测试通过。

## 阶段 30：事务与元数据加固（已完成）
- **元数据保真**：新增 `src/fs_meta.rs`，TAR 解包与文件发布完整保留 SUID/SGID、属主和扩展属性；同时解析 GNU tar `SCHILY.xattr.*` 与 libarchive `LIBARCHIVE.xattr.*`（Base64），`security.capability` 不再被丢弃。
- **原生打包**：`builder` 写包时保留权限位和 xattrs；非 root 构建统一把归档属主归一化为 root，避免把开发用户的 UID 带进目标系统。
- **原子发布**：新增 `src/transaction.rs`。每个文件先写同目录临时文件、应用完整元数据并 `fsync`，再 `rename(2)` 覆盖目标；旧文件用硬链接/改名快照。
- **崩溃恢复**：事务日志写入 `<rootfs>/.xrpkg-txn/<id>/journal`。下次事务开始前按日志和数据库状态判定提交或回滚，覆盖数据库提交前后的断电窗口。
- **卸载/升级回滚**：卸载先把文件移入快照，`post_remove` 或数据库提交失败时原样恢复；外部 `.deb`/`.rpm`/`.pkg.tar.zst` 升级复用同一事务，失败恢复旧文件和旧版本记录。卸载前还会检查目标 Rootfs 是否至少包含一个该包的独占文件，避免 `--root` 指错时只删数据库记录。
- **本地安装**：`xrpkg install ./foo.xpkg` 已接入统一求解/ABI/事务提交路径。
- **world 编排**：`build-world` 已完整接入 `main.rs`，clippy 与 fmt 保持全绿。
- **XROS 实机**：通过挂载 `/dev/nvme0n1p3` 安装 `noto-fonts-cjk 20240730-1`（14 个 TTC，约 299 MiB），刷新 fontconfig 缓存；新构建的 `xrpkg` 部署到 `/usr/bin/xrpkg`，旧二进制备份为 `/usr/bin/xrpkg.old`。
- **测试基线**：32 个测试目标、174 个测试通过，clippy `-D warnings` 与 `cargo fmt --check` 全绿；capability 用例在 root 下单独验证通过。

## 阶段 31：生产可用性收尾（已完成）
- **并发进程锁**：新增 `src/lock.rs`。`install`、`remove`、`--build`、`build-world`、`init` 在打开数据库/写文件之前按 Rootfs + 数据库路径获取 `flock(2)` 排他锁；第二个进程立即失败且不产生部分写入，不同目标可并行，只读命令不加锁。锁文件位于 `$XDG_RUNTIME_DIR/xrpkg/locks` 或 `/tmp/xrpkg-locks-<uid>`，不进入包清单，进程崩溃后由内核释放。
- **安装后触发器**：新增 `src/triggers.rs`。事务和数据库提交后，根据本次发布及升级删除的文件判定是否执行 `ldconfig`/`fc-cache`；每个触发器每次事务最多一次；工具取自目标 Rootfs，并在 hooks 的 chroot 沙箱内执行；工具缺失或退出非 0 只打印 `warning:`，不回滚已提交事务；`--no-hooks` 连触发器一起跳过。
- **RPM %caps**：新增 `src/rpm_caps.rs`，把 RPM `%caps` 文本解析为 Linux VFS `security.capability` 字节（REVISION_2/3、`all`、大小写不敏感、`=`/`+`/`-` 顺序应用）；`compat_rpm` 在普通文件上写入该 xattr；非法文本返回明确错误；非 root 写入失败让安装失败并回滚。
- **测试缓存隔离**：`tests/common::isolate_cache()` 为每个测试二进制设置独立临时 `XDG_CACHE_HOME`。连续 3 次全量 `cargo test` 全绿，测试后 `~/.cache/xrpkg` 没有新增文件，ETXTBSY 不再出现。
- **测试基线**：35 个测试目标、201 个测试通过；`cargo fmt --check` 与 `cargo clippy --all-targets -- -D warnings` 全绿。新增 `tests/locking.rs`、`tests/triggers.rs`、`tests/rpm_caps.rs` 及模块内单元测试。
- **实测**：在真实 glibc 2.44 Rootfs 上安装 zlib，目标 `/usr/sbin/ldconfig -p` 立即列出 `libz.so.1`；并发锁手工测试中第二个进程报“另一个 xrpkg 进程”，第一个进程正常完成。

## 阶段 32：XFCE/Xorg 兼容安装（实现已完成，XROS 端到端待验证）
- **发布覆盖链接**：目标位置已有符号链接/硬链接时，只删除链接本身再创建新文件，绝不通过链接写穿到链接目标；目标为目录仍然拒绝覆盖。
- **悬空符号链接**：允许包内符号链接先指向尚不存在的路径（由同批后续文件创建），但必须通过“最近的已存在祖先仍在 Rootfs 内”的检查，逃逸目标依旧拒绝。
- **依赖闭包外置**：新增 `--no-deps`，用于依赖闭包已经在 xrpkg 之外解决（手工缝合 Arch 包）的场景；只跳过预检，ABI 守门和事务发布仍然执行。
- **soname 映射**：`config/deps_map.toml` 增加 XFCE/Xorg 需要的 soname/虚拟依赖到 Arch 提供包的映射（glib2、libglvnd、systemd-libs、freetype2 等）。
- **内核配方**：`recipes/linux.toml` 启用 DRM/VBOXVIDEO/VWMWFX 和 framebuffer console，内核模块安装到 `/usr/lib/modules`。
- **测试**：新增 `publish_replaces_existing_file_with_hardlink`、`publish_replaces_symlinks_without_following_them`、`allows_dangling_symlink_target_for_later_package_files` 等用例；当时全量 174 个测试通过。

## 整体优化（2026-11-21）
- **兼容轨道符号链接**：`.deb`/`.rpm` 的相对符号链接改为通过统一的 `create_symlink` 安装，沿用 Rootfs 逃逸校验（悬空目标允许、绝对目标拒绝）；新增 4 个集成测试。
- **暂存目录统一**：新增 `src/staging.rs`，`main.rs` 与 `installer.rs` 共用同一实现；目录名冲突时自动重试，`Drop` 统一清理。
- **锁目录回退**：`XDG_RUNTIME_DIR` 不可写或不是绝对路径时自动回退 `/tmp/xrpkg-locks-<uid>`；`XRPKG_LOCK_DIR` 可显式覆盖，README 已记录。
- **帮助文案**：`--no-hooks` 明确说明同时跳过安装后缓存触发器（中英双语）。
- **工具链**：新增 `rust-toolchain.toml`（stable），本机不再需要手动设置 `RUSTUP_TOOLCHAIN`，普通 `cargo` 命令即可工作。
- **测试基线**：35 个测试目标、206 个测试通过；fmt/clippy 全绿。

## 阶段 33-M1：三生态能力模型基础（已完成）
- **模型**：新增 `src/ecosystem.rs`，定义 `Ecosystem`（native/arch/deb/rpm/any）、`Requirement`（kind/name/constraint/alternatives）、`CapabilityKey`、`ProvidedCapability`、`VersionKey`；版本比较 M1 只支持数字点分、soname ABI 整数，并处理 epoch/release；`~` 和 RPM rich dependency fail-closed。
- **三生态解析**：Arch `.PKGINFO` 的 depend/provides、RPM 的 Requires/Provides/Conflicts/Obsoletes、Debian 的 Depends/Pre-Depends/Provides/Conflicts 都解析为结构化需求；Debian `|` 保留为 alternatives，`:any` 等架构限定符剥离；RPM `pkgconfig(...)` 保留完整虚拟名，`/usr/bin/sh` 归为文件路径。
- **provides 索引**：新增 `src/provides.rs`；从元数据 provides 和暂存 ELF 的 `DT_SONAME` 提取提供能力，同一 soname 去重并保留第一个文件路径；扫描失败只 warning，不阻止安装。
- **SQLite**：新增 `installed_provides` 表；`PackageInstall` 携带 provides，与 `installed_packages` 在同一 SQLite 事务写入；升级先删旧 provides，卸载删除；失败回滚由原事务保证。
- **别名命名空间**：`config/deps_map.toml` 增加 `[arch.aliases]`/`[deb.aliases]`/`[rpm.aliases]`；旧 `[mappings]` 标为 legacy，只供 sync/仓库旧路径；soname 出现在别名 key 或目标时直接报错。
- **本地安装**：`install_deb`/`install_rpm`/本地 `.pkg.tar.zst` 使用结构化预检（已安装 provides → 已安装包名 → 别名 → 仓库候选），并在发布前做 `DT_NEEDED` 闭包校验；`--no-deps` 跳过两项并打印 warning，ABI 守门仍执行；仓库 Arch 下载路径保持旧逻辑。
- **测试**：新增 `tests/ecosystem.rs`、`tests/provides.rs`、`tests/compat_local.rs`，覆盖三生态解析、provides/ELF 扫描、SQLite 升级/卸载、三种本地包闭环、缺失 soname 和 `--no-deps`；当前 38 个测试目标、234 个测试通过，fmt/clippy 全绿。
- **已知边界**：soname 只允许同生态；原生包与旧仓库路径暂不写 provides；版本语义和 rich dependency 是最小实现；`installed_packages` 仍以包名为 key；别名命中时只应用目标约束，原始约束尚未求交（M2 完善）。

## 阶段 33-M1.1：provides 数据保护与版本假阳性修复（已完成）
- **旧路径保留 provides**：`PackageInstall.provides` 改为 `Option<Vec<ProvidedCapability>>`；`Some(list)` 先删旧记录再写入，`Some(vec![])` 明确清空，`None` 不删除也不写入。本地 `.deb`/`.rpm`/本地 `.pkg.tar.zst` 传 `Some(...)`；仓库下载的 Arch 与原生 `.xpkg` 传 `None`；旧仓库路径升级时打印 warning 保留旧 provides。
- **release fail-closed**：`compare_package_versions` 拆出 epoch/upstream/release；epoch 不同直接比较，upstream 按点分数字比较，upstream 相同时 release 缺失或相同视为相等，release 不同返回明确错误；`~`、`+`、非数字 upstream 继续 fail-closed。
- **provides 版本非空 + 迁移**：`installed_provides.version` 改为 `TEXT NOT NULL DEFAULT ''`；旧数据库在事务内重建表并把 NULL 归一化为 ''；写入 None → ''，读取 '' → None。新增旧 schema 迁移测试和重复无版本提交测试。
- **ELF 扫描优化**：`scan_elf_provides` / `scan_elf_needed` 先 `File::open` 读 4 字节 magic，非 ELF 不再全量读取；不足 4 字节或读取失败计入 warning。
- **测试**：38 个测试目标、239 个测试通过；fmt/clippy 全绿。新增 None 保留/Some 清空、release 假阳性、旧 schema 迁移、无版本去重、大非 ELF 文件跳过等用例。

## 阶段 33-M2A：系统基线 provides 与仓库 Arch provides（已完成）
- **WP0 小修**：`read_elf` 对不足 4 字节的文件静默跳过；旧仓库 provides warning 改用 `ui::warn`（双语/ASCII 回退）；`VersionConstraint::matches` 的 `=` 在两侧 release 存在性不同或 release 不同时返回 false（fail-closed），`>=` 语义不变。
- **native provides**：`installer::install_changes` 为每个 native 包写入自提供 Package 能力 + 暂存 ELF 的 `DT_SONAME`（仅扫描该包 files）；新增 `provides::backfill_native_provides`，按 `installed_files` + 目标 Rootfs 为旧 native 包回填，已有 provides 的包跳过，幂等；本地兼容安装预检前调用，Rootfs 不可读时 warning。
- **跨生态策略**：新增 `ProviderPolicy { native_baseline: true, cross_ecosystem_soname: false }`；`ProvidedCapability::satisfies_with_policy` / `ProvidesIndex::find_with_policy` 仅对 soname 放宽 native→其他生态；Package/Virtual 规则不变；`ResolveContext`/`missing_needed` 接入策略。
- **仓库 Arch provides**：`ArchRepoEntry` 解析 `%PROVIDES%`；`RepoPackage` 新增 `depends_raw`/`provides`（serde 默认空，兼容旧索引）；`sync` 写入索引；`ArchDownload` 携带仓库条目。仓库 Arch 安装在有这些字段时走新模型（解析 `depends_raw`、构造 repository provides、闭包校验、写 provides），缺失时回退旧路径并 warning 要求重新 sync。
- **测试**：新增 native 安装写 provides、旧库回填幂等、native libc 满足 Deb/RPM soname、native baseline 策略、仓库 mock provides/depends_raw 新模型、旧索引回退等用例；当前 38 个测试目标、243 个测试通过，fmt/clippy 全绿。
- **手工证据**：临时 Rootfs 安装带 `libc.so.6` SONAME 的 native fixture 后，依赖它的 `.deb`/`.rpm` 预检与闭包通过；mock 仓库 provider/consumer 的 Arch 安装走新模型成功。

## 阶段 33-M2B：包身份、全量回填与仓库索引 v2（已完成）
- **复合身份**：数据库四张表迁移为 `(ecosystem, name)`；`installed_packages.version/version_raw`、`installed_files`、`installed_hooks`、`installed_provides` 全部按生态隔离；旧库在事务内迁移，未知 origin 中止并保留旧库，`PRAGMA foreign_key_check` 为空。
- **API/CLI**：`InstalledPackage` 增加 `ecosystem`，`PackageInstall` 增加 `ecosystem`；`list_files/list_hooks/package_exists/file_claimed_by_other/commit/remove_package_records/list_provides` 全部复合身份；`uninstall::remove_package` 接收 ecosystem；`xrpkg list` 增加 Ecosystem 列；`remove` 同名多生态时报错并支持 `--origin native|arch|deb|rpm`。
- **全量回填**：`backfill_installed_provides` 覆盖 native/arch/deb/rpm，只对没有 Soname provides 的包扫描 installed_files，写自提供 + Soname，幂等；install_deb/install_rpm/install_arch（新旧路径）预检前调用。
- **仓库索引 v2**：`RepoPackage.depends_raw/provides` 改为 `Option<Vec<String>>`；`RepoIndex.format=2`；v2 叶子包 `Some(vec![])` 走新模型，v1 缺字段回退并 warning；`repository_provides` 单个坏条目只 warning 并跳过；`ArchDownload.new_model` 由 format + 字段存在性决定。
- **RPM 别名**：新增 `rtld(GNU_HASH)` -> `any:glibc >= 2.44`，RPM fixture 同时依赖 `libc.so.6()(64bit)` 验证通过。
- **别名约束求交**：同方向下界/上界取更强；`=` 与另一约束做包含检查；混合方向/矛盾约束 fail-closed，错误信息包含源约束和目标约束。
- **测试**：39 个测试目标、253 个测试通过；新增旧库迁移/回滚、同名跨生态共存/卸载歧义、全量回填、RPM 回填、仓库 v2 叶子包、坏 provides 跳过、rtld、别名求交等用例；fmt/clippy 全绿。

## 阶段 33-M2C：文件路径依赖、跨生态策略与回填/迁移加固（已完成）
- **文件路径依赖**：`LocalDb::file_owners()` 一次返回全部 `(ecosystem, package, path)`；新增 `provides::FileOwners`（`from_installed`/`add`/`find`/`find_any`），路径规范化为无前导 `/` 的相对形式，折叠 `//`、`.`，拒绝 `..`；`ResolveContext` 增加 `file_owners`。`try_resolve` 对 `FilePath` 只查已安装文件属主，不做全盘扫描；目标 Rootfs 内若需求路径是符号链接，会按链接目标再匹配一次。找不到时明确报错“仓库候选没有文件清单”。`missing_needed` 仍只处理 soname。
- **跨生态文件策略**：`ProviderPolicy` 增加 `cross_ecosystem_files: false`；native 属主继续由 `native_baseline` 兜底，非 native 跨生态文件默认拒绝。新增 CLI `--allow-cross-ecosystem-soname` / `--allow-cross-ecosystem-files`，开关打开时打印混装 ABI/路径 warning；`preflight_compat_requirements` 和 `check_needed_closure` 都使用同一策略。
- **回填加固**：`backfill_installed_provides` 在循环外只调用一次 `list_provides()`，用 `group_provides_by_package` 按 `(ecosystem, package)` 分组；保留旧的非 Soname provides，再合并自提供和新扫描 Soname。
- **迁移孤儿**：身份迁移的 `installed_provides` 复制改为 `JOIN installed_packages_old ON p.name = ip.package`（M2D 又补上 `ip.ecosystem = p.origin`）；统计未 join 的孤儿，warning 后丢弃，`foreign_key_check` 仍为 0，不因孤儿回滚整库迁移。
- **v1 索引弃用**：`repo::update` / `load_cached` 对 format<2 或缺 `depends_raw`/`provides` 的索引 warning：“v1 仓库索引将在 M2E 移除，请重新运行 `xrpkg sync`”。
- **sync 覆盖式重建**：新增 `repo::replace_arch_index_entries`，重新 sync 时保留原生 `.xpkg` 条目，整体替换 Arch 条目并写 format=2；被镜像删除的包从索引消失，旧 `provides`/`depends_raw` 不残留。
- **测试**：39 个测试目标、263 个测试通过；新增 `/bin/sh` native/Arch 跨生态、路径规范化、按身份共享路径、符号链接目标、`ProviderPolicy::strict()`、20 包回填、迁移孤儿、v1 warning、重新 sync 覆盖等用例；fmt/clippy 全绿。

## 阶段 33-M2D：三套版本语义（已完成）
- **Debian**：`compare_versions` 按 dpkg 语义拆 `epoch:upstream-revision`；epoch 整数，upstream/revision 使用 `verrevcmp`（字母/数字段交替、`~` 低于空串、其他字符按权重），`+`、`.`、字母不再 fail-closed。
- **RPM**：按 `epoch:version-release` 拆包，version/release 使用 `rpmvercmp`；支持 `~`（低于空串）和 `^`（高于空串但低于其他字符），数字段按数值比较。
- **Arch**：按 `epoch:pkgver-pkgrel` 拆包，pkgver/pkgrel 使用 pacman vercmp 的段比较；复用 RPM 段比较核心但不启用 `~`/`^` 特殊语义（与系统 `vercmp` 一致）。M2D 曾按空串比较缺失 pkgrel；M2E 已按 `vercmp` 修正为“任一侧缺 pkgrel 则忽略 pkgrel”。
- **约束与别名**：删除 `strict_package_equal` M1 特判，`=` 直接用生态比较器（Debian/RPM 的 `=1.0` 不匹配 `1.0-1`；Arch 见 M2E）；`>=`/`<=`/`>`/`<`、`ProvidedCapability::satisfies`、`combine_alias_constraints`、`constraint_allows` 全部走同一入口。`Any` 生态版本比较继续报错；native `.xpkg` 仍用 `capability::Version`。
- **迁移 join 修复**：provides 复制条件加上 `ip.ecosystem = p.origin`，生态不一致按孤儿丢弃；`count_orphan_provides` 同步，warning 统计准确。
- **v1 弃用**：warning 文案改为“将在 M2E 移除”。
- **测试**：新增 `tests/version_semantics.rs`（7 个用例）覆盖三套表驱动、`=` 精确性、`~`/`^`/epoch 范围、非法形态、别名求交；`compat_local` 新增 Debian/RPM/Arch 三个本地包 CLI 用例；更新 ecosystem 单元测试的旧 fail-closed 断言。40 个测试目标、273 个测试通过；fmt/clippy 全绿。

## 阶段 33-M2E：Arch vercmp 对齐与 legacy/v1 清理（已完成）
- **Arch vercmp**：`compare_arch_versions` 只在两侧 pkgrel 都非空时比较 pkgrel；任一侧缺省则忽略，因此 `1.0 == 1.0-1`、`=1.0` 匹配 `1.0-1`，与系统 `vercmp` 一致。Debian/RPM 的 `=` 仍严格。
- **删除 legacy 映射**：`DependencyMapper` 只保留别名表（`load_or_create`/`alias`/`aliases`）；检测到 `[mappings]` 直接报错并提示迁移到 `[*.aliases]` 后重新 sync。删除 `mappings` 字段、legacy 模板、`map_dependency`/`map_capability*`/`external_dependency_name` 以及三个 compat 模块的 `mapped_requirements`。
- **sync 结构化**：sync 用 `parse_arch_requirement` 解析 `%DEPENDS%`，只把 `glibc` 与 GLIBC 基线比较；其他依赖视为由同仓库/系统提供。`sync_mirror*` 删除 `deps_map_path` 参数。`RepoPackage.requires` 对 Arch 条目保存结构化需求的显示文本，native solver 仍只消费 `origin=None` 的原生包。
- **删除 v1 索引**：`RepoIndex.format` 只接受 2；v1 报错“v1 仓库索引已移除，请重新运行 `xrpkg sync`”。删除 `warn_legacy_index`、`ArchDownload.new_model`/`uses_new_model`、`install_arch` 的旧回退分支；v2 Arch 条目必须有 `depends_raw`/`provides`。`replace_arch_index_entries` 仍可把旧 v1 索引原地升级为 v2（保留原生条目）。
- **`--no-native-baseline`**：将 `ProviderPolicy.native_baseline` 设为 false，打印 warning；跨生态 soname/file 开关保持独立。默认仍为 true。
- **测试**：40 个测试目标、278 个测试通过；新增 Arch vercmp 交叉表（含缺 pkgrel）、`--no-native-baseline` soname/文件路径、v1 拒绝后重新 sync、legacy `[mappings]` 拒绝、native solver 忽略 Arch requires 等用例；fmt/clippy 全绿。

## 阶段 33-M2F：系统级硬化与最终收口（已完成）
- **repo_add v1 升级**：新增 `load_index_for_rebuild`，`repo-add` 与 `replace_arch_index_entries` 共用；v1 索引保留原生条目、丢弃 Arch 条目并 warning，重建为 format 2；未知 format 报错。
- **崩溃注入**：`transaction::test_crash_point` 仅在 `cfg!(debug_assertions)` 下读取 `XRPKG_TEST_CRASH_POINT`；注入点位于 installer 的“发布后”和“DB 提交后、日志清理前”；命中时 `std::process::abort()`。release 构建为空操作。
- **只读 Rootfs**：`Transaction::begin`/发布错误信息补充“目标 Rootfs 可能只读或权限不足”；只读根目录在提交前失败，DB 无记录；只读子目录发布失败时回滚已发布文件并保留旧文件。
- **`--root /`**：CLI 在打开数据库前拒绝字面量 `/`，并对已存在路径做规范化，因此 `/./`、`//` 也会失败；`Rootfs::prepare` 保留拒绝。错误提示挂载目标分区后使用 `--root <挂载点>`。未添加 `--allow-live-root`。
- **测试**：新增 `tests/crash_recovery.rs`（2 个 CLI 级崩溃恢复用例）、repo v1 升级 2 个用例、`--root /` 与 `/./`、`//` 别名 2 个用例、只读根目录/只读子目录 2 个用例。41 个测试目标、286 个测试通过；`cargo build --release --locked` 通过，release 二进制忽略故障点。
- **文档**：README/PROGRESS/agent prompt 更新到阶段 33-M2F。

## 当前任务 (In Progress)
**阶段 34：原生基线补齐（glibc 2.44 + Linux 7.1.8）**
- 补齐 `recipes/glibc.toml` 到 2.44：源码 URL/SHA256、FHS 补丁、configure 与安装步骤；以 `repo/glibc-2.44.xpkg` 的文件清单和 `ldd --version` 验收。
- 补齐 `recipes/linux.toml` 到 7.1.8：保留 NVMe/ext4/EFI/framebuffer/DRM 配置，模块安装到 `/usr/lib/modules/7.1.8`。
- 验证 `xrpkg --build` 与 `build-world` 的构建顺序；按需更新 `recipes/system.toml`。
- 重建 `repo/xrpkg-repo.toml`（v2），覆盖 `repo/` 全部产物，不再保留只索引 8 个包的旧清单。
- 不动阶段 33 的兼容轨道模型；不开放 `--root /`。

**阶段 33 遗留边界（非本阶段）**
- 非 native 跨生态默认策略仍关闭。
- 仓库候选文件清单（core.files）未实现；文件路径依赖只查已安装文件。
- 真实断电注入、root 下只读盘实机验证未覆盖。

## 已知差距 (Known Gaps)
- 配方落后于基线：`recipes/glibc.toml` 仍是 2.39，`recipes/linux.toml` 是 6.7.4；`repo/glibc-2.44.xpkg` 存在，但无法用当前仓库内的配方重建（阶段 34 处理中）。
- `repo/xrpkg-repo.toml` 只索引了 `repo/` 的一部分产物（8 个包），与目录内容不同步；阶段 34 会用 v2 索引重建覆盖。
- `.deb`/`.rpm` 的绝对符号链接与 `.deb` 硬链接尚未支持；相对符号链接已覆盖。
- 仓库索引只接受 v2；v1 索引必须重新 sync 才能使用，Arch 条目缺少 `depends_raw`/`provides` 会被拒绝。
- 非 native 跨生态 soname/文件路径默认关闭，可通过 CLI 开关显式放开；文件路径依赖只查已安装文件清单，仓库候选没有文件清单。
- Debian/RPM/Arch 三套版本语义已实现，Arch 缺 pkgrel 的语义已对齐 `vercmp`；空版本、非数字 epoch、`Any` 生态版本比较和 RPM rich dependency 仍 fail-closed。
- 文档已对齐到阶段 31/32/33-M1/M2A/M2B/M2C/M2D/M2E/M2F 的实际状态；此前 `AGENTS.md` 的“仅标准库/禁止 resolvo”和旧测试计数均已修正。