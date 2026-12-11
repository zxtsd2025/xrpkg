# xrpkg 阶段 34 · Agent 提示词：原生基线补齐

> 用法：把下面整段复制给新的开发 agent。本阶段只做原生轨道基线，不改阶段 33 的兼容轨道模型。

---

你接手的是 `xrpkg` 项目。仓库 `/home/zxtsd/xrpkg`，当前 HEAD `1f78569`（阶段 33 已完成，286 tests / 41 targets）。工作区里 `AGENTS.md`、`PROGRESS.md`、本文件是阶段 34 的文档改动，不要 reset/checkout/clean，不要 commit，除非使用者明确要求。

## 0. 任务与边界

**目标**：把原生轨道配方补齐到项目基线 **glibc 2.44 + Linux Kernel 7.1.8**，并重建 `repo/xrpkg-repo.toml`（v2），使 `repo/` 的产物可以用仓库内配方重建、索引与目录一致。

**本次必须完成**：

1. `recipes/glibc.toml` 从 2.39 更新到 2.44，能从源码构建并在临时 Rootfs 中验证 `ldd --version` 为 2.44。
2. `recipes/linux.toml` 从 6.7.4 更新到 7.1.8，保留 NVMe/ext4/EFI/framebuffer/DRM 配置，模块安装到 `/usr/lib/modules/7.1.8`。
3. 按需更新 `recipes/system.toml` 的顺序/注释，验证 `xrpkg --build` 与 `build-world`。
4. 用 v2 索引重建 `repo/xrpkg-repo.toml`，覆盖 `repo/` 全部 `.xpkg` 产物。
5. 更新 `README.md`、`PROGRESS.md`、`AGENTS.md` 的状态/配方表；保持 286 tests 全绿。

**本次不做**：

- 不改阶段 33 的兼容轨道模型（`ecosystem`、`provides`、`(ecosystem, name)`、版本语义、仓库 v2 格式）。
- 不开放 `--root /`；不碰 `/dev/nvme*`、XROS 启动分区、`/etc`、真实 GPG 密钥。
- 不做 `core.files`、非 native 跨生态默认策略、活根安装。
- 不新增 Rust 依赖；不改 ABI/事务/锁/触发器。

## 1. 先读与基线

```sh
cd /home/zxtsd/xrpkg
git status --short
git rev-parse --short HEAD
cargo fmt --check
cargo clippy --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test
```

期望 286 passed / 41 targets。ETXTBSY 时清理 `~/.cache/xrpkg/downloads/fetched-*` 和 logs 后重跑。

必读：

1. `AGENTS.md`：基线、ABI 守门、依赖白名单、工程纪律。
2. `PROGRESS.md`：阶段 34 任务、已知差距。
3. `recipes/glibc.toml`、`recipes/linux.toml`、`recipes/system.toml`。
4. `repo/glibc-2.44.xpkg` 与 `repo/glibc-2.39.xpkg` 的实际文件清单。
5. `repo/xrpkg-repo.toml` 当前内容（8 个包，阶段 34 要重建）。

环境：原生 Arch Linux，x86_64，rustc 1.100；`target/debug` 可达十余 GB，不要 `cargo clean`；源码下载走 `~/.cache/xrpkg/downloads`；构建临时目录在 `/var/tmp`，可用 `XRPKG_BUILD_TMP` 改写。

## 2. 现状与已知事实

- `recipes/glibc.toml` 仍是 2.39，源码 `glibc-2.39.tar.xz`，补丁 `glibc-2.39-fhs-1.patch`。
- `recipes/linux.toml` 仍是 6.7.4，源码 `linux-6.7.4.tar.xz`；配置已包含 NVMe/ext4/EFI/framebuffer/DRM/VBOXVIDEO/VWMWFX。
- `repo/glibc-2.44.xpkg` 存在（约 34 MiB），`metadata.toml` 只有 `name = "glibc"`、`version = "2.44"`；包内 `usr/lib/ld-linux-x86-64.so.2 --version` 显示 2.44。它**不是**当前配方产出的，只能作为参考，不能代替“从配方重建”。
- `repo/xrpkg-repo.toml` 只索引了 8 个包，`repo/` 有 19 个 `.xpkg`；阶段 34 必须重建。
- 仓库索引只接受 v2（`format = 2`），Arch 条目必须带 `depends_raw`/`provides`；原生 `.xpkg` 条目 `origin` 为空。
- `xrpkg` 的 ABI 基线是 `GLIBC_2.44`，`src/abi.rs` 的 `MAX_GLIBC_VERSION = "2.44"`，不要改。

## 3. WP1：glibc 2.44

### 3.1 源码与补丁

- 优先使用 GNU 官方源码：
  `https://ftp.gnu.org/gnu/glibc/glibc-2.44.tar.xz`（以实际可访问的官方镜像为准）。
- 下载后计算 SHA256 并写入配方；不要沿用 2.39 的哈希，也不要凭空写哈希。
- 现有 `glibc-2.39-fhs-1.patch` 可能不适用于 2.44：
  - 先尝试应用到 2.44；
  - 失败则按 2.39 补丁的意图移植到 2.44（`rootsbindir=/usr/sbin`、ldd 的 `RTLDLIST`、`/etc/ld.so.conf` 等），保存为 `recipes/glibc-2.44-fhs-1.patch`；
  - 不要静默删掉 FHS 相关步骤。
- 如果官方源码不可访问、SHA 无法验证、补丁无法可靠移植：**停止并报告**，不要用 `repo/glibc-2.44.xpkg` 反推一个假配方。

### 3.2 配方

更新 `recipes/glibc.toml`：

- `version = "2.44"`；
- `source` 指向 2.44 tarball + 真实 SHA256；
- `patches` 指向 2.44 补丁（若需要）；
- `build`/`package` 中的目录名、补丁名全部改为 2.44；
- 保留现有 configure 意图（`--prefix=/usr --disable-werror --enable-kernel=4.19 --enable-stack-protector=strong --disable-nscd libc_cv_slibdir=/usr/lib`），如 2.44 有变更，在报告中说明；
- 保留 `/etc/ld.so.conf`、`/usr/sbin` rootsbindir、`ldd` 的 sed 处理。

### 3.3 构建与验收

```sh
XRPKG_BUILD_TMP=/var/tmp \
target/release/xrpkg --build recipes/glibc.toml \
  --root /tmp/xrpkg-stage34-glibc \
  --db /tmp/xrpkg-stage34-glibc/local.db
```

- 构建日志在 `~/.cache/xrpkg/logs/glibc-build.log` / `glibc-package.log`；失败先看日志，不要直接 `--no-sandbox` 绕过。
- 验收：
  - `repo/glibc-2.44.xpkg` 由本次配方产出；
  - `repo/glibc-2.44.xpkg` 内 `usr/lib/ld-linux-x86-64.so.2 --version` 显示 2.44；
  - `xrpkg` 安装到临时 Rootfs 后，`/usr/bin/ldd --version` 或 `ld-linux --version` 显示 2.44；
  - 文件清单包含 `usr/lib/libc.so.6`、`usr/lib/ld-linux-x86-64.so.2`、`usr/include`、`etc/ld.so.conf` 等关键路径；
  - 与 `repo/glibc-2.44.xpkg` 的关键路径对比，允许构建时间戳/调试信息差异，不允许版本或关键路径缺失。
- 不要安装到宿主 `/`；不要 `--root /`。

## 4. WP2：Linux 7.1.8

### 4.1 源码

- 官方源码：`https://cdn.kernel.org/pub/linux/kernel/v7.x/linux-7.1.8.tar.xz`（以实际可访问的 kernel.org 镜像为准）。
- 计算并写入 SHA256；不要沿用 6.7.4 哈希。
- 源码不可访问/SHA 不符：停止报告。

### 4.2 配方

更新 `recipes/linux.toml`：

- `version = "7.1.8"`；
- `source` 指向 7.1.8 tarball + 真实 SHA256；
- `build`/`package` 所有 `linux-6.7.4` 目录名改为 `linux-7.1.8`；
- 保留现有 `make defconfig` + `scripts/config` 的配置意图：
  - `BLK_DEV_NVME=y`、`EXT4_FS=y`、`EFI=y`、`FB=y`、`FB_EFI=y`、`FB_VESA=y`、`FRAMEBUFFER_CONSOLE=y`、`FAT_FS=y`、`VFAT_FS=y`、`DEVTMPFS=y`、`DEVTMPFS_MOUNT=y`、`DRM=y`、`DRM_FBDEV_EMULATION=y`、`DRM_VBOXVIDEO=y`、`DRM_VMWGFX=y`；
  - 如果 7.1.8 的 Kconfig 符号改名/移除，在报告中列出并做最小替代，不要静默删掉启动关键项；
- 模块安装路径改为 `/usr/lib/modules/7.1.8`；
- 保留 `bzImage` 安装到 `/boot` 的步骤。

### 4.3 构建与验收

```sh
XRPKG_BUILD_TMP=/var/tmp \
target/release/xrpkg --build recipes/linux.toml \
  --root /tmp/xrpkg-stage34-linux \
  --db /tmp/xrpkg-stage34-linux/local.db
```

- 验收：
  - `repo/linux-7.1.8.xpkg` 产出；
  - `make kernelrelease` 或包内 `usr/lib/modules/7.1.8` 存在；
  - `boot/bzImage` 存在且 `file` 识别为 Linux kernel x86 boot executable；
  - `.config` 中上述关键项为 `=y`；
  - 不要求在本阶段启动 7.1.8；XROS 实机启动是后续验收。

## 5. WP3：system 与 build-world

- 检查 `recipes/system.toml`：glibc 在 binutils/gcc 之前，linux 最后；注释中的版本号同步为 2.44 / 7.1.8。
- `xrpkg --build` 已分别验证 glibc/linux；`build-world` 会按清单构建并安装：
  - 若 `repo/<name>-<ver>.xpkg` 已存在，`build-world` 会跳过构建并复用；
  - 可以用临时 Rootfs 跑一次，确认顺序和断点续传；
  - 不要写宿主 `/`，不要用 `--root /`。
- 如果 `build-world` 因旧 `repo/` 产物版本不匹配而卡住，先清理/重建对应 `.xpkg`，不要用假文件绕过。

## 6. WP4：重建仓库索引 v2

- 目标：`repo/xrpkg-repo.toml` 与 `repo/*.xpkg` 一致，`format = 2`。
- 用现有 CLI 逐个加入（不要手工拼 TOML）：

```sh
cd /home/zxtsd/xrpkg
rm -f repo/xrpkg-repo.toml
for pkg in repo/*.xpkg; do
  target/release/xrpkg repo-add repo "$pkg"
done
```

- 如果某个 `.xpkg` 是测试 fixture/损坏包导致 `repo-add` 失败：
  - 先定位原因；
  - 不要把它写进索引，也不要在报告里隐瞒；
  - 在报告中列出被排除的包和理由。
- 验收：
  - `repo/xrpkg-repo.toml` 第一行 `format = 2`；
  - 包数量与通过校验的 `.xpkg` 数量一致；
  - `glibc` 只有 2.44 一个版本（版本锁定），不得出现 2.39 与 2.44 并存；
  - `xrpkg search glibc`、`xrpkg list` 可运行；
  - 不要自动签名；签名仍走既有 `repo-sign` 流程，需要使用者提供 KEY_ID。

## 7. 文档与验收

- `README.md`：配方表更新 glibc 2.44 / Linux 7.1.8；删除“配方 2.39/6.7.4”的过时说明。
- `PROGRESS.md`：阶段 34 标为完成；已知差距中删除“配方落后”“索引不同步”两条；记录实际源码 URL/SHA、构建结果。
- `AGENTS.md`：把“当前状态”中的“配方仍是 2.39/6.7.4、无法重建”更新为阶段 34 已补齐；保留 ABI 2.44 和其他已知差距。只改这一段，不要改架构约束。
- 全量验证：

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test
git diff --check
cargo build --release --locked
```

- 期望 286 tests 全绿（配方改动不应改变 Rust 测试数；若新增配方元数据测试，报告新增数）。

## 8. 工程纪律

- 源码、SHA、补丁、构建命令必须可复现；不要用 `repo/` 里的旧产物反推哈希。
- 不改阶段 33 的兼容轨道代码；不改 ABI 基线；不新增依赖。
- 构建日志、临时 Rootfs 放 `/tmp` 或 `/var/tmp`，不要留 `/var/tmp/xrpkg-*` 残渣。
- 不碰 `/dev/nvme*`、XROS 启动分区、`/etc`、真实 GPG。
- 不 commit/push；保留工作区改动供使用者验收。

## 9. 停手条件

- 官方源码不可访问、SHA 无法验证、补丁无法可靠移植。
- 7.1.8 Kconfig 关键启动项无法保留，且没有明确替代。
- 构建失败是宿主工具链/磁盘/时间问题，无法在本次可靠完成。
- 需要新增依赖、改 ABI/事务语义、或动兼容轨道模型。

遇到以上情况：停止，保留已完成的配方/日志，报告具体失败点和下一步需要使用者决定什么；不要把旧 `.xpkg` 复制成新产物。

## 10. 交付报告

中文报告：

1. HEAD、环境、基线 test 结果。
2. `recipes/glibc.toml` 的源码 URL/SHA256、补丁处理、configure 决策；实际构建命令和日志关键行。
3. `repo/glibc-2.44.xpkg` 的 `ld-linux --version`、关键文件清单；与旧 2.44 参考包的差异。
4. `recipes/linux.toml` 的源码 URL/SHA256、关键 Kconfig 项、`kernelrelease`/模块路径/bzImage 验收。
5. `build-world` 结果或未执行原因。
6. `repo/xrpkg-repo.toml` 的 format/包数、被排除的包及理由。
7. `README/PROGRESS/AGENTS` 改了哪些段落。
8. fmt/clippy/test/release 实际输出。
9. 未完成项/风险与下一步（XROS 实机启动 7.1.8、工具链重建等）。

---

本阶段完成后，原生轨道应能用仓库内配方重建 glibc 2.44 和 Linux 7.1.8，`repo/` 索引与产物一致；剩余工作转向 XROS 实机启动验证和后续配方维护。
