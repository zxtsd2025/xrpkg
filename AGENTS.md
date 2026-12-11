# AGENTS.md — xrpkg 项目规范

## 一、命名约定（严格遵守）
- **项目名：xrpkg**。仓库名、workspace 名、CLI 可执行文件名使用 `xrpkg`。
- **包格式名：xpkg**。包文件后缀为 `.xpkg`，格式相关的类型/模块名使用 `xpkg` 前缀。
- 两者不可混用。`xrpkg` 指项目，`xpkg` 指包格式。

## 二、项目定位与目标
xrpkg 是为自建 LFS 发行版从零构建的包管理器。系统基线紧跟最新稳定版 LFS（目标是 glibc 2.44 + Linux Kernel 7.1.8）。包含两条轨道：
1. **原生轨道**：LFS 源码包，格式为 `.xpkg`，从源码编译。
2. **兼容轨道**：直接解析并安装上游 `.deb` / `.rpm` / `.pkg.tar.zst` 二进制包（类似 debootstrap/pacstrap 的机制），由 xrpkg 统一记录文件清单和依赖关系。不强制转换为 .xpkg。

**兼容轨道的验收标准**：安装后能成功运行。提交前同时做 ABI 基线校验和 `DT_NEEDED` 闭包校验；依赖解析基于 provides 和已安装文件归属。

> **当前状态（2026-12）**：ABI 守门基线是 `GLIBC_2.44`。兼容轨道阶段 33-M2F 已收口：
> 包身份为 `(ecosystem, name)`，依赖由 provides、ELF `DT_SONAME` 和已安装文件归属解析，
> 版本按 Debian/RPM/Arch 分派，仓库索引只接受 v2，legacy `[mappings]` 与 v1 回退已移除，
> `--root /` 仍拒绝。原生轨道配方仍是 glibc 2.39 / Linux 6.7.4；`repo/glibc-2.44.xpkg`
> 存在但无法用当前配方重建，详见 `PROGRESS.md` 的“已知差距”。

## 三、核心架构决策（不可偏离）
1. **求解与提交两阶段分离**：求解阶段只产出行动计划，不触碰系统；提交阶段才执行 ABI 校验、落盘、数据库更新。
2. **求解内核**：使用 `resolvo`（纯 Rust），已接入主流程（`src/resolvo_solver.rs`）；手写玩具求解器保留在 `src/solver.rs` 作为对照基线，不要删除。
3. **冻结策略（真·冻结）**：
   - 不使用 ReadOnly 文件系统。
   - **版本锁定**：在仓库层，glibc 只有一个版本，求解器不会去升级它。
   - **符号封顶（ABI 守门员）**：在提交阶段，解析待安装 ELF 的 `.gnu.version_r`，提取最高 `GLIBC_*` 版本，若高于基线（如 `GLIBC_2.44`），直接拒绝安装。
4. **AI 辅助映射（兼容轨道）**：AI 是映射表的**生成者和维护者**，不是运行时决策者。AI 将分析结果固化为静态配置文件（知识库），xrpkg 运行时只查表，保证可复现性和可审计性。
5. **兼容轨道身份与版本**：
   - 包身份是 `(ecosystem, name)`；文件、hook、provides 按复合身份隔离。
   - 依赖由包元数据 provides、ELF `DT_SONAME` 和已安装文件归属解析；native 作为系统基线，非 native 跨生态默认关闭，需要 CLI 显式开关。
   - 版本比较按生态分派：Debian dpkg、RPM rpmvercmp、Arch pacman vercmp；native `.xpkg` 仍使用 `capability::Version`。
   - 仓库索引只接受 v2，Arch 条目必须带 `depends_raw`/`provides`；legacy `[mappings]` 已删除，只保留 `[*.aliases]`。

## 四、技术约束
- Rust（edition 2021+）。第三方依赖采用**白名单制**，当前白名单（2026-12，见 `Cargo.toml`）：`serde`、`toml`、`resolvo`、`rusqlite`、`tar`、`zstd`、`goblin`、`ar`、`deb822-lossless`、`flate2`、`liblzma`、`rpm`、`ureq`、`sha2`、`indicatif`、`xattr`、`base64`、`libc`；测试依赖 `tempfile`。
- 新增依赖必须先说明用途并同步更新本白名单；能用现有依赖实现时不要引入新 crate。
- 不自行发明版本比较、SAT 求解等轮子：native `.xpkg` 的点分版本在 `src/capability.rs`；兼容轨道的 Debian/RPM/Arch 版本比较在 `src/ecosystem.rs`；依赖求解交给 `resolvo`。
- 函数职责用中文注释写清楚。

## 五、协作模式（重要）
- 使用者懂 C 语言和 LFS 系统底层（动态链接、符号版本），但不精通 Rust。
- **实现决策由 agent 做，方向验收由使用者做。**
- 每个闭环的产出必须能用一条命令运行，并由使用者肉眼判断对错。
- 交付时必须报告：改了哪些文件、函数职责、实际输出、关键决策理由。
- **只实现当前任务明确要求的内容。不要提前搭架子。** 涉及 deb/rpm/arch 兼容处理的决策，只允许在“兼容轨道”阶段讨论。

## 六、工程纪律
- 新模块先写测试再实现。修改前先 `cargo test`。
- 提交前 `cargo clippy --all-targets -- -D warnings` 和 `cargo fmt --check` 必须通过。
- 主路径不得留下 `todo!()` / `unimplemented!()`。