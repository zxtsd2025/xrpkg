# xrpkg

**English** · [中文](#zh)

<a id="english"></a>
## English

`xrpkg` is a package manager built for a from-scratch Linux distribution. It has two tracks:

- **Native track**: build LFS-style source recipes into `.xpkg` packages, then sign them for a repository.
- **Compatibility track**: install upstream `.deb`, `.rpm`, and `.pkg.tar.zst` packages while recording their files and hooks in one local SQLite database.

The project targets **glibc 2.44** and **Linux 7.1.8** on x86_64. Stage 34 is updating the checked-in recipes from the LFS 12.1 set (currently glibc 2.39 / Linux 6.7.4) to those versions; see [Recipes](#recipes), `PROGRESS.md` → “阶段 34”, and “已知差距”.

> **Status:** experimental, phase 34 (native baseline update, in progress). The stage 33 compatibility model — `(ecosystem, name)` identity, provides/file dependencies, Debian/RPM/Arch version semantics, repository v2, and the M2F system hardening — is complete and covered by tests. Stage 34 is refreshing the glibc/Linux recipes to the project baseline and rebuilding the repository index. This is not yet a production package manager; a full XFCE/Xorg install on XROS is not yet documented.

### Highlights

- **`.xpkg` native format**  
  zstd-compressed tar archives with `metadata.toml`, file payload, and lifecycle hooks.

- **resolvo-based dependency solving**  
  Capability/version solving with incremental plans and installed-package tracking.

- **SQLite state**  
  `installed_packages`, `installed_files`, `installed_hooks`, and `installed_provides` are keyed by `(ecosystem, name)` and are the source of truth for uninstall and upgrade.

- **ABI guard**  
  Every ELF file is checked against the GLIBC baseline before it is published to the target root.

- **Lifecycle hooks**  
  `pre_install`, `post_install`, `pre_remove`, `post_remove`, `pre_upgrade`, and `post_upgrade` run inside an unprivileged chroot sandbox.

- **Metadata fidelity**  
  SUID/SGID bits, ownership, and extended attributes (including `security.capability`) survive extraction, native packaging, and publication. Both GNU tar `SCHILY.xattr.*` and libarchive `LIBARCHIVE.xattr.*` PAX records are decoded.

- **Atomic transactions and crash recovery**  
  Every published file is written to a temporary file, fully synced, and moved into place with `rename(2)`. Old files are snapshotted under `<root>/.xrpkg-txn`; failures restore them, and a journal plus database-state check recovers after power loss.

- **Upgrade, downgrade, and uninstall rollback**  
  Old files are snapshotted, obsolete files are removed transactionally, and failed hooks or database commits restore both the filesystem and the previous package record.

- **OpenPGP repository signing**  
  Indexes and packages use detached `.sig` files verified against an explicit trusted keyring.

- **Isolated build sandbox**  
  Build and package steps run in a user/mount namespace with a read-only `/usr`, private `/tmp`, and bound source/output directories.

- **Arch repository sync and compatibility install**  
  Parse a Pacman `core.db`, download `.pkg.tar.zst` files concurrently, run the ABI guard, and install `origin = "arch"` packages through the compatibility track. External upgrades and uninstalls use the same transactional snapshots as native packages.

- **Publishing over occupied paths**  
  Files and links can be published over existing symlinks or hardlinks without writing through them. A symlink target may be created later by the same package as long as its nearest existing ancestor stays inside the root. `--no-deps` skips dependency preflight for closures resolved outside xrpkg.

- **Local `.xpkg` install**  
  `xrpkg install ./foo.xpkg` validates metadata, preflights dependencies, runs the ABI guard, and commits through the same transaction path as repository installs.

- **Process lock for mutating commands**  
  `install`, `remove`, `--build`, `build-world`, and `init` take an exclusive `flock(2)` lock keyed by the target rootfs and database. A second process fails fast before any write; different targets stay parallel, and a crashed process cannot leave a blocking lock.

- **Post-install cache triggers**  
  After a successful commit, `ldconfig` and `fc-cache` run from the target rootfs inside the hook sandbox when the transaction touches library or font paths. Failures only print `warning:`; they never roll back committed files.

- **RPM file capabilities**  
  RPM `%caps` text is parsed into Linux VFS `security.capability` bytes (REVISION_2/3), so files such as `ping` keep their capabilities after a compatibility install.

- **Ecosystem-aware dependency model (M1)**
  Local `.deb`/`.rpm`/`.pkg.tar.zst` installs use structured requirements, per-ecosystem aliases, and a provides index built from metadata plus ELF `DT_SONAME`; `DT_NEEDED` closures are checked before publishing.

- **Standardized, localized CLI output**  
  Chinese/English is selected from `LC_ALL`/`LC_MESSAGES`/`LANG`; non-UTF-8 terminals automatically fall back to ASCII English. Actions use `::`, `->`, `[ok]`, `warning:`, and `error:`, with aligned tables; colors only appear on a TTY. `--help`, `--version`, and `list` are first-class commands.

- **Concurrent downloads with colored progress bars**  
  Per-package bars show speed, bytes, percentage, and ETA; they hide automatically when stderr is not a TTY.

- **LFS recipes**  
  Reference recipes for `hello`, `zlib`, `binutils`, `glibc`, `gcc`, `linux`, `bash`, and `coreutils`.

### Requirements

- Linux with user namespaces and `unshare`
- Rust 2021 toolchain (tested with 1.100). The repository's `rust-toolchain.toml` pins the stable channel, so plain `cargo` works; if you still see “no default toolchain is configured”, run `rustup default stable` or prefix commands with `RUSTUP_TOOLCHAIN=stable`.
- C toolchain (`cc`, `make`) for bundled SQLite/zstd/xz
- `gpg` for repository signatures
- `tar`, `gzip`, and `zstd` for compatibility and sync workflows
- `sudo` only for optional chroot/device-node experiments

Build and verify:

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Install the binary somewhere on `PATH`:

```sh
install -Dm755 target/release/xrpkg ~/.local/bin/xrpkg
# or system-wide
sudo install -Dm755 target/release/xrpkg /usr/local/bin/xrpkg
```

After configuring `config/mirrors.toml`, the release binary can be smoke-tested with:

```sh
xrpkg sync --all --jobs 4
```

For a copy-paste agent handoff, see [docs/AGENT_COMPILE_INSTALL_PROMPT.md](docs/AGENT_COMPILE_INSTALL_PROMPT.md).

### Disk usage

`cargo test` compiles debug dependencies and test binaries under `target/debug`; a full run can use many GB (debug info and incremental artifacts). In this workspace `target/debug` currently holds about **18 GiB** (including historical incremental artifacts) and `target/release` about **976 MiB**. The installed `xrpkg` binary itself is only **9.7 MiB**.

After installing the release binary, reclaim space with:

```sh
# keep target/release, remove debug/test artifacts
rm -rf target/debug

# or remove all Cargo artifacts (also deletes target/release/xrpkg)
cargo clean
```

For disk-constrained CI, disable debug info and incremental compilation:

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test
```

### Quick start

Build and install a native package:

```sh
xrpkg --build recipes/hello.toml \
  --root /tmp/xrpkg-root \
  --db /tmp/xrpkg-root/local.db
```

Install a local `.xpkg` directly:

```sh
xrpkg install ./hello-1.0.xpkg   --root /tmp/xrpkg-root   --db /tmp/xrpkg-root/local.db
```

The default target root is `/var/tmp/xrpkg-rootfs`. When run from the build tree, the default database is `var/lib/xrpkg/local.db`; an installed binary such as `/usr/bin/xrpkg` uses `/var/lib/xrpkg/local.db` instead.

Use `xrpkg list` to inspect installed packages; `xrpkg --help` shows all commands. State-changing operations print a compact transaction summary instead of dumping the whole database.

Remove a package:

```sh
xrpkg remove hello --root /tmp/xrpkg-root --db /tmp/xrpkg-root/local.db
# if a native and an Arch package share the name, choose one:
xrpkg remove hello --origin native --root /tmp/xrpkg-root --db /tmp/xrpkg-root/local.db
```

### Build behavior

Build and package commands run in a sandbox by default:

```text
/var/tmp/xrpkg-build
/var/tmp/xrpkg-build-sandbox
```

The sandbox:

- read-only binds `/usr` for the host toolchain;
- mounts a private tmpfs at `/tmp`;
- binds `/proc` and `/dev`;
- binds the prepared source tree at `/src` and the package output at `/pkg`;
- clears host environment variables;
- injects only `PATH`, `PKGDIR`, `SRCDIR`, `HOME=/tmp`, `TMPDIR=/tmp`, and `MAKEFLAGS`.

Default concurrency:

```text
MAKEFLAGS=-j8
```

Override it:

```sh
xrpkg --build recipes/linux.toml --jobs 4
```

A recipe can also provide:

```toml
[env]
MAKEFLAGS = "-j6"
```

CLI `--jobs` wins over `[env]`, and both win over the default.

Build logs are written outside the project:

```text
~/.cache/xrpkg/logs/<name>-build.log
~/.cache/xrpkg/logs/<name>-package.log
```

For debugging only:

```sh
xrpkg --build recipes/hello.toml --no-sandbox
```

### Source cache and temporary paths

Downloads follow the XDG cache specification:

```text
$XDG_CACHE_HOME/xrpkg/downloads
# or
~/.cache/xrpkg/downloads
```

Build temp directories live under `/var/tmp`:

```text
/var/tmp/xrpkg-build
/var/tmp/xrpkg-build-sandbox
/var/tmp/xrpkg-hooks
/var/tmp/xrpkg-upgrade
```

They can be redirected with:

```sh
XRPKG_BUILD_TMP=/tmp xrpkg --build recipes/hello.toml
```

### Repositories and OpenPGP

Repository configuration example:

```toml
keyring = "/etc/xrpkg/trusted.gpg"

[[repos]]
name = "local"
url = "file:///srv/xrpkg/repo"
```

The keyring contains exported public keys:

```sh
gpg --export <KEY_ID> > /etc/xrpkg/trusted.gpg
```

Sign a package and index:

```sh
xrpkg repo-add /srv/xrpkg/repo hello-1.0.xpkg --key <KEY_ID>
xrpkg repo-sign <KEY_ID> /srv/xrpkg/repo/xrpkg-repo.toml
```

Fetch and verify repository data:

```sh
xrpkg update --config ~/.config/xrpkg/repos.toml
xrpkg install hello --config ~/.config/xrpkg/repos.toml
```

`update` verifies `xrpkg-repo.toml.sig`; `install` verifies `<package>.xpkg.sig` before unpacking. A missing signature, a bad signature, or a key outside the configured keyring is rejected.

### Compatibility packages

```sh
xrpkg install ./package.deb
xrpkg install ./package.rpm
xrpkg install ./package.pkg.tar.zst
```

Debian, RPM, and Arch metadata are parsed, dependencies are resolved through the provides/aliases model (`config/deps_map.toml` now contains only `[*.aliases]`), and the resulting files and hooks are recorded in the native SQLite database. External packages are not converted into `.xpkg`. Legacy `[mappings]` soname entries were removed in M2E; Arch sonames are supplied by package provides. Relative symlinks from `.deb`/`.rpm` payloads are installed with the same rootfs-escape validation as native packages; absolute symlink targets are rejected. RPM `%caps` strings are converted to Linux VFS `security.capability` bytes; writing that xattr requires root or `CAP_SETFCAP`, and failure aborts the install instead of silently dropping the capability.

Use `--no-deps` when the dependency closure is resolved outside xrpkg (for example a hand-assembled Arch closure): it skips dependency preflight and the `DT_NEEDED` closure check with a warning, while the ABI guard and transactional publish still run.

### Ecosystem dependency model (M1)

Local compatibility installs use structured capabilities instead of one global dependency map:

- each requirement carries an ecosystem (`native`/`arch`/`deb`/`rpm`/`any`), a kind (package, soname, virtual package, file path, or rich), a version constraint, and Debian-style alternatives;
- provides come from package metadata and ELF `DT_SONAME`; they are stored in the `installed_provides` table with provider package and (for sonames) file path;
- aliases live under `[arch.aliases]`, `[deb.aliases]`, and `[rpm.aliases]` in `config/deps_map.toml`; soname keys are rejected because sonames must come from provides;
- local installs resolve requirements against installed provides, installed package names, aliases, and repository candidates, then validate every `DT_NEEDED` against the target and package provides before publishing;
- `--no-deps` skips both checks with a warning; the ABI guard still runs.

M1 keeps sonames same-ecosystem, with one M2A exception: a native provider (default `native_baseline = true`) may satisfy another ecosystem's soname; non-native cross-ecosystem substitution is off by default. M1 initially used a minimal comparator (epoch plus numeric dotted upstream, with differing releases failing closed); M2D below replaces it with the three real ecosystem comparators. The old `[mappings]` table was removed in M2E; only `[*.aliases]` are accepted.

M1.1 hardened the data path: a legacy repository-path upgrade does not recompute provides, so the old rows are preserved (with a warning); `installed_provides.version` is now `NOT NULL DEFAULT ''` with an in-place migration for existing databases; and ELF scanning reads the 4-byte magic before loading the full file, skipping large non-ELF payloads.

M2A extends provides to the native track: native `.xpkg` installs record package-self and ELF `DT_SONAME` provides, and older native installations are backfilled once from `installed_files` plus the target rootfs. A new provider policy (`native_baseline = true`, `cross_ecosystem_soname = false`) lets native libraries satisfy `libc.so.6`-style sonames for `.deb`/`.rpm`. Arch repository indexes now carry raw `depends` and `provides`; M2E removed the legacy fallback, so v2 Arch entries must carry both fields.

M2B migrates package identity to `(ecosystem, name)`: the database tables, uninstall, file ownership and `remove` are all ecosystem-aware, so a native and an Arch package with the same name coexist. `remove` refuses to guess when a name is ambiguous and accepts `--origin <native|arch|deb|rpm>`. Provides backfill now covers every ecosystem (including RPM) and only scans packages without a Soname record. Repository indexes are v2: `provides`/`depends_raw` are `Option<Vec<String>>`, so a v2 leaf package with two empty lists still uses the new model. M2E later removed the v1 fallback entirely. Alias constraints are intersected for same-direction bounds and mixed or contradictory bounds fail closed. RPM `rtld(GNU_HASH)` maps to glibc.

M2D replaces the minimal dot-decimal compatibility comparator with three ecosystem-specific implementations: Debian uses dpkg's `epoch:upstream-revision` rules including `~`, mixed alphabetic/numeric segments and exact revisions; RPM uses `rpmvercmp` over `epoch:version-release` including `~` and `^`; Arch uses pacman vercmp over `epoch:pkgver-pkgrel` including alphabetic `pkgver` segments and `pkgrel`. `=` uses the ecosystem comparator (Debian/RPM `=1.0` does not match `1.0-1`; Arch follows `vercmp`, so `=1.0` matches `1.0-1`), while `>=`, `<=`, `>`, `<`, alias constraint intersection and provider matching all use the same comparator. Native `.xpkg` versions remain decimal dotted versions via `capability::Version`; empty versions, non-numeric epochs and `Any` version comparisons still fail closed.

M2E aligns the Arch comparator with the system `vercmp`: `pkgrel` is compared only when both sides have one, so `1.0 == 1.0-1` and `=1.0` matches `1.0-1` (Debian/RPM remain strict). It also removes the legacy `[mappings]` table: a config containing it now fails to load with a migration error, and sync parses Arch dependencies structurally, checking only `glibc` against the GLIBC baseline. Repository indexes must be v2; a v1 index is rejected with an instruction to re-run `xrpkg sync`, and the old Arch installation fallback is gone. `--no-native-baseline` disables the native soname/file fallback while leaving the cross-ecosystem flags independent.

M2F closes the system-level edges: `repo-add` can upgrade a v1 index in place to v2 (native entries kept, old Arch entries dropped with a warning), debug-only crash points exercise recovery after publish and after the DB commit, a read-only target root fails before committing and leaves the database unchanged (or rolls back a published file), and `--root /` is rejected with a mount-point instruction. The crash injection is compiled as a no-op in release builds; the release binary is built with `cargo build --release --locked`.

M2C adds file-path requirements (for example RPM `Requires: /bin/sh`). Paths are normalized (leading `/`, `//` and `.` are folded; `..` is rejected) and matched only against the installed file inventory, never by scanning the whole rootfs; if the requested path is a symlink in the target root, its target is matched once. A native owner satisfies another ecosystem's file path through `native_baseline`, while non-native cross-ecosystem matches stay off unless `--allow-cross-ecosystem-files` (or `--allow-cross-ecosystem-soname` for sonames) is passed; both flags print a warning because mixing distributions can break ABIs and paths. Provides backfill reads the table once and groups by package, and identity migration drops orphan provides rows with a warning instead of rolling back. M2E later removed v1 indexes; a fresh `xrpkg sync` replaces the Arch entries in the index instead of merging, so deleted packages and old `provides`/`depends_raw` values do not linger.

### Arch repository sync and installation

Configure one or more Arch repository directories in `config/mirrors.toml`:

```toml
[[mirrors]]
name = "tuna"
url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/"
priority = 1
```

Sync all configured mirrors, a named mirror, or a direct URL:

```sh
xrpkg sync --all
xrpkg sync tuna
xrpkg sync https://mirrors.ustc.edu.cn/archlinux/core/os/x86_64/
```

`sync` downloads `.pkg.tar.zst` files concurrently, checks SHA256, runs the ABI guard, and indexes accepted packages with `origin = "arch"`. The index records raw Arch `depends` and `provides`; repository Arch installs use them with the provides model, while indexes without these fields fall back to the legacy path and print a warning asking for a re-sync. `--jobs <n>` controls the download worker count. Progress bars are colored and only drawn when stderr is a terminal; in scripts and CI they are hidden automatically.

A synced Arch package is installed through the compatibility track:

```sh
xrpkg install acl
```

Native `.xpkg` candidates win when both tracks provide the same name. Use `--prefer-arch` to force the Arch package. `xrpkg install` downloads the `.pkg.tar.zst` from the configured mirrors, runs the ABI guard, publishes files and symlinks, and records `origin = "arch"` in SQLite.

`--jobs <n>` also controls sync concurrency; the default is `min(available_parallelism, 8)`. `--repo-dir <dir>` overrides the default `repo/` destination. `sync` refreshes the local repository only; the existing signature policy is unchanged. Sign the index before `xrpkg update`:

```sh
xrpkg repo-sign <KEY_ID> repo/xrpkg-repo.toml
xrpkg update --config ~/.config/xrpkg/repos.toml
xrpkg install acl
```

### Upgrade and downgrade

Install or upgrade to the newest repository version:

```sh
xrpkg install pkg-a
```

Pin a version:

```sh
xrpkg install pkg-a=1.0
```

Allow an explicit downgrade:

```sh
xrpkg install pkg-a=1.0 --allow-downgrade
```

Without `--allow-downgrade`, a lower target version is rejected before download.

### Concurrent operations

Commands that modify a target rootfs or its database (`install`, including local `.deb`/`.rpm`/`.pkg.tar.zst` files, plus `remove`, `--build`, `build-world`, and `init`) acquire an exclusive `flock(2)` lock before opening the database or touching the filesystem. The lock identity is the pair of target rootfs and database path:

```text
xrpkg install hello --root /mnt/xros --db /mnt/xros/var/lib/xrpkg/local.db
# second process with the same pair: fails immediately
# different --root/--db pairs: run in parallel
```

A conflicting process prints an error and exits non-zero without writing anything. Locks live under `$XDG_RUNTIME_DIR/xrpkg/locks` (or `/tmp/xrpkg-locks-<uid>` when no runtime directory is usable); set `XRPKG_LOCK_DIR` to override this location, which is useful for tests and containers. Lock files never enter package manifests and are released by the kernel if the process crashes. Read-only commands (`list`, `search`, `help`, `version`) do not take the lock.

### Post-install cache triggers

After the transaction and database commit succeed, xrpkg rebuilds target caches at most once per transaction:

- `ldconfig` when published or removed files touch `usr/lib/`, `lib/`, `lib64/`, `usr/lib64/`, `usr/local/lib/`, any `*.so`/`*.so.*`, or `/etc/ld.so.conf*`;
- `fc-cache` when they touch `usr/share/fonts/`, `usr/local/share/fonts/`, `/etc/fonts/`, or `usr/share/fontconfig/`.

The tools are taken from the target rootfs and executed inside the same chroot sandbox as lifecycle hooks, so the host's glibc never rewrites the target cache. If the tool is missing or exits non-zero, xrpkg prints `warning:` and keeps the committed transaction: `ld.so.cache` and fontconfig caches are not part of a package manifest and can always be rebuilt. `--no-hooks` skips triggers together with hooks.

### Cache cleanup

```sh
xrpkg clean
```

`clean` keeps:

- the version currently installed in the database;
- the newest version in the current repository index.

It deletes other cached `.xpkg` files and their `.sig` files, then reports package count, signature count, and freed bytes.

### Rootfs initialization and chroot

Create the basic files for a target root:

```sh
xrpkg init --root /tmp/xrpkg-root
```

This creates `/etc/passwd`, `/etc/group`, `/etc/hosts`, `/etc/resolv.conf`, `/etc/nsswitch.conf`, `/etc/ld.so.conf`, and the standard `/bin`, `/sbin`, `/lib`, and `/lib64` symlinks.

For a chroot smoke test, install a working glibc and runtime libraries first, then create device nodes:

```sh
sudo mknod -m 666 /tmp/xrpkg-root/dev/null c 1 3
sudo mknod -m 600 /tmp/xrpkg-root/dev/console c 5 1
sudo chroot /tmp/xrpkg-root /bin/bash
```

### Project layout

```text
src/
  main.rs        CLI and command dispatch
  abi.rs         ELF GNU version check against the GLIBC baseline
  capability.rs  version parsing and package capability constraints
  builder.rs     source recipes, sandbox, logging
  installer.rs   staging, ABI checks, upgrade transactions
  lock.rs        process lock keyed by rootfs and database
  fs_meta.rs     permissions, ownership, xattrs, and PAX decoding
  transaction.rs atomic publish, snapshots, journal, crash recovery
  triggers.rs    post-install ldconfig and fc-cache selection/execution
  uninstall.rs   database-driven removal and empty-directory cleanup
  world.rs       recipes/system.toml orchestration (build-world)
  hooks.rs       lifecycle hooks and hook sandbox
  repo.rs        repository indexes, cache, downloads, cleanup
  download.rs    streaming HTTP/local downloads and progress bars
  ecosystem.rs   ecosystem, requirement, capability and version model
  provides.rs    provides index, ELF SONAME/NEEDED scan, dependency resolution
  ui.rs          localized CLI output, tables, help, and color policy
  mirrors.rs     config/mirrors.toml loading and priority resolution
  sync.rs        Arch core.db sync and parallel ingest
  sign.rs        OpenPGP detached signatures
  state.rs       SQLite state
  staging.rs     shared install staging directories
  metadata.rs    scenario/repository TOML loading
  deps_map.rs    external dependency and soname mapping
  rpm_caps.rs    RPM %caps text to security.capability bytes
  solver.rs      toy solver kept as the resolvo baseline
  resolvo_solver.rs dependency solving
  xpkg.rs        .xpkg writer/reader and safe extraction
  compat_*.rs    deb/rpm/arch compatibility tracks
recipes/         LFS build recipes
config/          repository config, deps map, and mirrors.toml
tests/           integration tests
repo/            built package artifacts (ignored)
var/             local SQLite state (ignored)
```

### Recipes

| Recipe | Version |
|---|---|
| `hello` | 1.0 |
| `zlib` | 1.3.1 |
| `binutils` | 2.42 |
| `glibc` | 2.39 |
| `gcc` | 13.2.0 |
| `linux` | 6.7.4 |
| `bash` | 5.2.21 |
| `coreutils` | 9.4 |

> The ABI guard baseline is `GLIBC_2.44`. The currently committed glibc recipe still builds 2.39; stage 34 is updating it to 2.44 and the Linux recipe to 7.1.8. `repo/glibc-2.44.xpkg` was produced outside this recipe set and cannot currently be rebuilt from this tree; see `PROGRESS.md` → “阶段 34” and “已知差距”.

### Tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Current local result: **286 tests passed across 41 test targets**. Some tests require `unshare`, user namespaces, `gpg`, `setcap` (root-only capability test), and `zstd`.

Each test binary uses its own temporary `XDG_CACHE_HOME`, so parallel test binaries no longer share `~/.cache/xrpkg` and cannot collide with `Text file busy` (ETXTBSY).

### Security model and scope

`xrpkg` validates:

- repository index signatures;
- package signatures;
- package SHA-256;
- ELF GLIBC symbol versions;
- archive paths and symlink targets;
- database file ownership before deleting shared files.

The build sandbox isolates mounts and the filesystem view, but it is not a virtual machine and does not create a separate network namespace. Do not treat untrusted recipes as safe.

### Limitations

- Not production-ready.
- The ABI baseline is `GLIBC_2.44`; the committed glibc recipe still builds 2.39 while stage 34 updates it to 2.44. `repo/glibc-2.44.xpkg` cannot currently be rebuilt from this tree.
- LFS glibc/gcc recipes are present and configure-verified; full toolchain builds are long and hardware-dependent.
- Compat tracks record external packages in the same database with an ecosystem label, but do not rewrite their dependency metadata.
- `.deb`/`.rpm` payloads support relative symlinks only; absolute targets and `.deb` hardlinks are not installed.
- `sync` does not sign the repository automatically; the existing `repo-sign` step is still required before `xrpkg update`.
- Only the Arch/Pacman ecosystem is synced in this phase; apt/dnf are not implemented.
- Repository signatures depend on a system `gpg` installation.
- The checked-in `repo/xrpkg-repo.toml` indexes only part of `repo/`; regenerate it with `repo-add` before treating it as a complete index.
- Writing RPM `security.capability` requires root or `CAP_SETFCAP`; the root-only capability test is skipped otherwise.
- Live-root installation is not supported: `--root /` (including `/./` and `//`) is rejected before opening the database. Mount the target partition and pass `--root <mountpoint>`.
- Crash injection (`XRPKG_TEST_CRASH_POINT`) is debug-only; release builds ignore it. Read-only-target recovery tests skip themselves when run as root because `chmod 0555` cannot simulate a read-only filesystem there.
- Post-install `ldconfig`/`fc-cache` are best-effort: missing tools or failures only warn and leave committed files in place.
- Native providers satisfy non-native sonames and file paths by default (`native_baseline`); `--no-native-baseline` disables that fallback. Non-native cross-ecosystem substitution requires `--allow-cross-ecosystem-soname` / `--allow-cross-ecosystem-files` and emits a warning.
- File-path dependencies resolve only from installed files and one symlink target inside the target root; repository candidates have no file list, so they cannot satisfy a file path. No full rootfs scan is performed.
- Compat version comparison follows Debian dpkg, RPM `rpmvercmp` and Arch pacman vercmp, including Debian/RPM `~`, RPM `^`, epochs, revisions and alphabetic segments; Arch compares `pkgrel` only when both sides have one. Native `.xpkg` still uses decimal dotted versions. Empty versions, non-numeric epochs, `Any` version comparisons and RPM rich dependencies remain fail-closed.
- Repository indexes must be v2. v1 indexes are rejected with an instruction to re-run `xrpkg sync`; Arch entries must have `depends_raw`/`provides` (empty lists are valid). Re-running sync replaces old Arch entries rather than merging.
- Package identity is `(ecosystem, name)`; legacy single-key databases are migrated automatically, and unknown origins abort the migration without changing the old database.
- Alias constraints are intersected only for same-direction bounds; mixed bounds and contradictory equal bounds fail closed. Legacy `[mappings]`, v1 indexes and the old sync path are removed; only `[arch.aliases]`/`[deb.aliases]`/`[rpm.aliases]` are accepted.

[中文](#zh)

---

<a id="zh"></a>
## 中文

[English](#english) · **中文**

`xrpkg` 是面向从零构建的 Linux 发行版的包管理器，包含两条轨道：

- **原生轨道**：把 LFS 风格的源码配方构建为 `.xpkg` 包，再为仓库签名。
- **兼容轨道**：安装上游 `.deb`、`.rpm`、`.pkg.tar.zst`，并把文件与 hooks 统一记录到本地 SQLite 数据库。

当前目标基线为 **glibc 2.44 + Linux 7.1.8**、x86_64。阶段 34 正在把仓库内 LFS 12.1 配方（当前仍是 glibc 2.39 / Linux 6.7.4）更新到该基线；见“配方”、`PROGRESS.md` 的“阶段 34”和“已知差距”。

> **状态：** 实验性，阶段 34（原生基线更新，进行中）。阶段 33 的兼容轨道模型——`(ecosystem, name)` 身份、provides/文件依赖、Debian/RPM/Arch 版本语义、仓库 v2 与 M2F 系统加固——已完成并有测试覆盖；阶段 34 正在把 glibc/Linux 配方更新到项目基线并重建仓库索引。还不是生产级包管理器；XROS 上的完整 XFCE/Xorg 安装尚未形成文档。

### 主要特性

- **原生 `.xpkg` 格式**：zstd 压缩 tar，包含 `metadata.toml`、文件载荷和生命周期 hooks。
- **resolvo 依赖求解**：支持能力/版本约束、增量计划和已安装包状态。
- **SQLite 状态**：`installed_packages`、`installed_files`、`installed_hooks`、`installed_provides` 以 `(ecosystem, name)` 为身份，是卸载和升级的唯一事实来源。
- **ABI 守门**：发布到目标 Rootfs 前检查 ELF 的 GLIBC 符号版本。
- **生命周期 hooks**：`pre_install`、`post_install`、`pre_remove`、`post_remove`、`pre_upgrade`、`post_upgrade` 在非特权 chroot 沙箱中执行。
- **元数据保真**：解包、原生打包和发布都会保留 SUID/SGID、属主和扩展属性（包括 `security.capability`）；同时解析 GNU tar `SCHILY.xattr.*` 与 libarchive `LIBARCHIVE.xattr.*` 两种 PAX 记录。
- **原子事务与崩溃恢复**：每个待发布文件先写入临时文件并 `fsync`，再用 `rename(2)` 原子替换。旧文件快照保存在 `<root>/.xrpkg-txn`；失败时恢复，断电后由日志加数据库状态自动判定提交或回滚。
- **升级、降级与卸载回滚**：旧文件进入快照，废弃文件在事务内清理；hook 或数据库提交失败时，文件系统和旧包记录一起恢复。
- **OpenPGP 仓库签名**：索引和包使用分离 `.sig`，按显式信任 keyring 验证。
- **隔离构建沙箱**：user/mount namespace、只读 `/usr`、独立 `/tmp`、绑定源码和输出目录。
- **Arch 仓库同步与兼容安装**：解析 Pacman `core.db`，并发下载 `.pkg.tar.zst`，通过 ABI 守门后按 `origin = "arch"` 走兼容轨道安装。外部包的升级与卸载同样使用事务快照。
- **覆盖已有路径的发布**：文件和链接可以覆盖已有的符号链接/硬链接，但绝不通过链接写穿到目标；符号链接可以先指向同批后续文件才会创建的路径，只要最近的已存在祖先仍在 Rootfs 内。`--no-deps` 用于依赖闭包已在 xrpkg 之外解决的场景。
- **本地 `.xpkg` 安装**：`xrpkg install ./foo.xpkg` 会校验元数据、预检依赖、运行 ABI 守门，并走与仓库安装相同的提交事务。
- **写操作进程锁**：`install`、`remove`、`--build`、`build-world`、`init` 在打开数据库或写文件之前获取 `flock(2)` 排他锁，身份由目标 Rootfs 和数据库路径共同决定。第二个进程立即失败且不产生部分写入；不同目标可以并行；进程崩溃后内核自动释放锁。
- **安装后缓存触发器**：事务和数据库提交成功后，按本次发布/删除的文件自动执行目标 Rootfs 的 `ldconfig` / `fc-cache`。失败只打印 `warning:`，不回滚已提交文件。
- **RPM 文件能力**：解析 RPM `%caps` 文本并编码为 Linux VFS `security.capability`（REVISION_2/3），`ping` 这类文件在兼容安装后仍保留 capability。
- **标准化、多语言 CLI**：根据 `LC_ALL`/`LC_MESSAGES`/`LANG` 选择中文或英文；非 UTF-8 终端自动回退到 ASCII 英文，避免方块。操作使用 `::`、`->`、`[ok]`、`warning:`、`error:` 和自动对齐表格；颜色只在 TTY 下启用。`--help`、`--version`、`list` 是一等命令。
- **并发下载与彩色进度条**：每个包显示速度、字节数、百分比和 ETA；stderr 不是终端时自动隐藏。
- **LFS 配方**：`hello`、`zlib`、`binutils`、`glibc`、`gcc`、`linux`、`bash`、`coreutils`。

### 环境要求

- Linux，支持 user namespace 和 `unshare`
- Rust 2021 工具链（已在 1.100 上验证）。仓库自带 `rust-toolchain.toml` 固定 stable 通道，直接运行 `cargo` 即可；如果仍报“no default toolchain is configured”，执行 `rustup default stable`，或在命令前加 `RUSTUP_TOOLCHAIN=stable`。
- C 工具链（`cc`、`make`），用于 bundled SQLite/zstd/xz
- 仓库签名需要 `gpg`
- 兼容/同步流程需要 `tar`、`gzip`、`zstd`
- 只有可选的 chroot/设备节点实验需要 `sudo`

构建并验证：

```sh
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

安装到 `PATH`：

```sh
install -Dm755 target/release/xrpkg ~/.local/bin/xrpkg
# 或系统级
sudo install -Dm755 target/release/xrpkg /usr/local/bin/xrpkg
```

配置好 `config/mirrors.toml` 后，可用 release 二进制做一次同步冒烟测试：

```sh
xrpkg sync --all --jobs 4
```

自动化编译/安装交接提示词见 [docs/AGENT_COMPILE_INSTALL_PROMPT.md](docs/AGENT_COMPILE_INSTALL_PROMPT.md)。

### 磁盘占用

`cargo test` 会在 `target/debug` 下编译 debug 依赖和测试二进制，完整跑一遍可能达到十几 GB（调试信息和增量产物）。本工作区当前 `target/debug` 约 **18 GiB**（含历史增量产物），`target/release` 约 **976 MiB**；真正安装的 `xrpkg` 二进制只有 **9.7 MiB**。

安装 release 二进制后，可以这样释放空间：

```sh
# 保留 target/release，删除 debug/测试产物
rm -rf target/debug

# 或删除全部 Cargo 产物（会同时删掉 target/release/xrpkg）
cargo clean
```

磁盘受限的 CI 可以关闭调试信息和增量编译：

```sh
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo test
```

### 快速开始

构建并安装原生包：

```sh
xrpkg --build recipes/hello.toml \
  --root /tmp/xrpkg-root \
  --db /tmp/xrpkg-root/local.db
```

直接安装本地 `.xpkg`：

```sh
xrpkg install ./hello-1.0.xpkg \
  --root /tmp/xrpkg-root \
  --db /tmp/xrpkg-root/local.db
```

默认 Rootfs 是 `/var/tmp/xrpkg-rootfs`。从构建目录运行时默认数据库是 `var/lib/xrpkg/local.db`；安装到 `/usr/bin/xrpkg` 后默认使用 `/var/lib/xrpkg/local.db`。

用 `xrpkg list` 查看已安装包；`xrpkg --help` 显示全部命令。状态变更操作只打印紧凑的事务摘要，不再倾倒整个数据库。

卸载：

```sh
xrpkg remove hello --root /tmp/xrpkg-root --db /tmp/xrpkg-root/local.db
# 同名 native/arch 并存时指定生态：
xrpkg remove hello --origin native --root /tmp/xrpkg-root --db /tmp/xrpkg-root/local.db
```

### 构建行为

build/package 默认在沙箱中执行：

```text
/var/tmp/xrpkg-build
/var/tmp/xrpkg-build-sandbox
```

沙箱会：

- 只读绑定宿主 `/usr` 提供工具链；
- 在 `/tmp` 挂载独立 tmpfs；
- 绑定 `/proc`、`/dev`；
- 把源码绑定到 `/src`，把打包输出绑定到 `/pkg`；
- 清空宿主环境变量；
- 只注入 `PATH`、`PKGDIR`、`SRCDIR`、`HOME=/tmp`、`TMPDIR=/tmp`、`MAKEFLAGS`。

默认并发：

```text
MAKEFLAGS=-j8
```

覆盖：

```sh
xrpkg --build recipes/linux.toml --jobs 4
```

配方中也可以写：

```toml
[env]
MAKEFLAGS = "-j6"
```

优先级：命令行 `--jobs` > `[env]` > 默认 `-j8`。

构建日志在项目外：

```text
~/.cache/xrpkg/logs/<name>-build.log
~/.cache/xrpkg/logs/<name>-package.log
```

仅用于调试：

```sh
xrpkg --build recipes/hello.toml --no-sandbox
```

### 源码缓存与临时路径

下载遵循 XDG 缓存规范：

```text
$XDG_CACHE_HOME/xrpkg/downloads
# 或
~/.cache/xrpkg/downloads
```

构建临时目录在 `/var/tmp`：

```text
/var/tmp/xrpkg-build
/var/tmp/xrpkg-build-sandbox
/var/tmp/xrpkg-hooks
/var/tmp/xrpkg-upgrade
```

可以用环境变量改写：

```sh
XRPKG_BUILD_TMP=/tmp xrpkg --build recipes/hello.toml
```

### 仓库与 OpenPGP

仓库配置示例：

```toml
keyring = "/etc/xrpkg/trusted.gpg"

[[repos]]
name = "local"
url = "file:///srv/xrpkg/repo"
```

keyring 中存放导出的公钥：

```sh
gpg --export <KEY_ID> > /etc/xrpkg/trusted.gpg
```

签名包和索引：

```sh
xrpkg repo-add /srv/xrpkg/repo hello-1.0.xpkg --key <KEY_ID>
xrpkg repo-sign <KEY_ID> /srv/xrpkg/repo/xrpkg-repo.toml
```

更新并安装：

```sh
xrpkg update --config ~/.config/xrpkg/repos.toml
xrpkg install hello --config ~/.config/xrpkg/repos.toml
```

`update` 验证 `xrpkg-repo.toml.sig`；`install` 在解包前验证每个 `.xpkg.sig`。缺失签名、签名错误、公钥不在信任环中都会被拒绝。

### 兼容轨道

```sh
xrpkg install ./package.deb
xrpkg install ./package.rpm
xrpkg install ./package.pkg.tar.zst
```

解析 Debian、RPM、Arch 元数据，通过 provides/别名模型解析依赖（`config/deps_map.toml` 现在只含 `[*.aliases]`），并把文件与 hooks 记录到 native SQLite 数据库。外部包不会被转换成 `.xpkg`。M2E 已移除 legacy `[mappings]` 中的 soname 条目；Arch soname 由包的 provides 提供。`.deb`/`.rpm` 中的相对符号链接会按与原生包相同的 Rootfs 逃逸规则校验后安装；绝对目标会被拒绝。RPM 的 `%caps` 文本会转换为 Linux VFS `security.capability` 字节；写入该属性需要 root 或 `CAP_SETFCAP`，失败时安装中止，而不是静默丢掉 capability。

依赖闭包已在 xrpkg 之外解决时（例如手工缝合的 Arch 闭包），可用 `--no-deps` 跳过依赖预检和 `DT_NEEDED` 闭包校验并打印 warning；ABI 守门和事务发布仍会执行。

### 生态依赖模型（M1）

本地兼容安装改用结构化能力，不再依赖一张全局依赖表：

- 每条需求携带生态（`native`/`arch`/`deb`/`rpm`/`any`）、种类（包名、soname、虚拟包、文件路径、rich）、版本约束和 Debian 的 `|` 替代项；
- provides 来自包元数据和 ELF `DT_SONAME`，连同提供者包名和 soname 文件路径写入 `installed_provides` 表；
- 别名位于 `config/deps_map.toml` 的 `[arch.aliases]`、`[deb.aliases]`、`[rpm.aliases]`；soname 不允许作为别名 key，必须由 provides 提供；
- 本地安装先查已安装 provides、已安装包名、别名和仓库候选，发布前再对暂存 ELF 的每个 `DT_NEEDED` 做闭包校验；
- `--no-deps` 会跳过预检和闭包校验并打印 warning，ABI 守门仍然执行。

M1 的 soname 只允许同生态满足；M2A 增加一个例外：native provider 默认可以为其他生态的 soname 兜底；非 native 跨生态替换默认关闭。M1 最初使用最小比较器（epoch + 数字点分 upstream，release 不同即 fail-closed）；M2D 已替换为三套真实的生态比较器。旧 `[mappings]` 已在 M2E 移除，只接受 `[*.aliases]`。

M1.1 加固了数据路径：旧仓库路径升级时不会重新计算 provides，而是保留旧记录并打印 warning；`installed_provides.version` 改为 `NOT NULL DEFAULT ''`，已有数据库会自动迁移；ELF 扫描先读 4 字节 magic，非 ELF 大文件不会被整体读入。

M2B 把包身份迁移为 `(ecosystem, name)`：数据库、卸载、文件归属和 `remove` 全部按生态区分，同名 native/arch 包可以共存；`remove` 遇到同名多生态会报错并提示 `--origin <native|arch|deb|rpm>`。provides 回填覆盖所有生态（包括 RPM），只扫描没有 Soname 记录的包。仓库索引升级为 v2：`provides`/`depends_raw` 是 `Option<Vec<String>>`，v2 叶子包的空列表仍走新模型；M2E 之后 v1 回退已完全移除。别名约束只做同方向求交，混合方向/矛盾 = 约束 fail-closed；RPM `rtld(GNU_HASH)` 映射到 glibc。

M2D 用三套生态专用实现替换最小点分兼容比较器：Debian 按 dpkg 的 `epoch:upstream-revision` 规则，支持 `~`、字母/数字混合段和精确 revision；RPM 按 `rpmvercmp` 比较 `epoch:version-release`，支持 `~` 和 `^`；Arch 按 pacman vercmp 比较 `epoch:pkgver-pkgrel`，支持字母 `pkgver` 段和 `pkgrel`。`=` 使用各生态比较器（Debian/RPM 的 `=1.0` 不匹配 `1.0-1`；Arch 按 `vercmp`，`=1.0` 匹配 `1.0-1`），`>=`、`<=`、`>`、`<`、别名约束求交和 provider 匹配都走同一比较器。native `.xpkg` 继续通过 `capability::Version` 使用点分十进制；空版本、非数字 epoch 和 `Any` 生态版本比较仍 fail-closed。

M2E 把 Arch 比较器对齐系统 `vercmp`：只有两侧都有 pkgrel 时才比较 pkgrel，因此 `1.0 == 1.0-1`、`=1.0` 匹配 `1.0-1`（Debian/RPM 仍保持严格）。同时删除 legacy `[mappings]`：配置中出现该表会直接报错并提示迁移；sync 改用 `parse_arch_requirement` 结构化解析 Arch 依赖，只对 `glibc` 检查 GLIBC 基线。仓库索引只接受 v2，v1 索引会报错并提示重新运行 `xrpkg sync`，旧的 Arch 安装回退路径已删除。新增 `--no-native-baseline`，关闭 native soname/文件路径兜底；跨生态开关仍各自独立。

M2F 收口系统级边界：`repo-add` 可以把 v1 索引原地升级为 v2（保留原生条目，丢弃旧 Arch 条目并 warning）；仅 debug 构建启用的崩溃注入覆盖“发布后/DB 提交后”恢复；只读目标 Rootfs 在提交前失败且 DB 不变（或已发布文件回滚）；`--root /` 被拒绝并提示使用挂载点。崩溃注入在 release 中是空操作，release 用 `cargo build --release --locked` 构建。

M2C 增加文件路径依赖（例如 RPM `Requires: /bin/sh`）。路径会规范化（折叠前导 `/`、`//` 和 `.`，拒绝 `..`），只匹配已安装文件清单，不扫描整个 Rootfs；如果需求路径在目标 Rootfs 中是符号链接，会按链接目标再匹配一次。native 属主可以按 `native_baseline` 为其他生态的文件路径兜底；非 native 跨生态默认拒绝，需显式加 `--allow-cross-ecosystem-files`（soname 对应 `--allow-cross-ecosystem-soname`），开关打开会打印混装警告。provides 回填改为只读一次表并按包分组；身份迁移遇到找不到所属包的 provides 孤儿记录只 warning 后丢弃，不再回滚。M2E 之后 v1 仓库索引已移除；重新 `xrpkg sync` 会整体替换旧 Arch 条目，被删除的包和旧 `provides`/`depends_raw` 不会残留。

M2A 把 provides 扩展到原生轨道：原生 `.xpkg` 安装会写入包自身能力和 ELF `DT_SONAME`；旧系统会基于 `installed_files` + 目标 Rootfs 自动回填一次。新增提供者策略（`native_baseline = true`、`cross_ecosystem_soname = false`），让 native 库为 `.deb`/`.rpm` 的 `libc.so.6` 等 soname 兜底。Arch 仓库索引现在记录原始 `depends` 和 `provides`；M2E 已删除旧回退路径，v2 Arch 条目必须带这两个字段。

### Arch 仓库同步与安装

在 `config/mirrors.toml` 中配置一个或多个 Arch 仓库目录：

```toml
[[mirrors]]
name = "tuna"
url = "https://mirrors.tuna.tsinghua.edu.cn/archlinux/core/os/x86_64/"
priority = 1
```

同步全部镜像、指定镜像或直接 URL：

```sh
xrpkg sync --all
xrpkg sync tuna
xrpkg sync https://mirrors.ustc.edu.cn/archlinux/core/os/x86_64/
```

`sync` 会并发下载 `.pkg.tar.zst`，校验 SHA256，运行 ABI 守门，并把通过的包以 `origin = "arch"` 写入本地索引。索引记录原始 Arch `depends` 与 `provides`；带这些字段的仓库 Arch 安装使用 provides 模型，缺失时回退旧路径并提示重新 `xrpkg sync`。`--jobs <n>` 控制下载线程数，默认是 `min(available_parallelism, 8)`；`--repo-dir <dir>` 可覆盖默认的 `repo/` 输出目录。stderr 不是终端时进度条自动隐藏，不污染 CI 日志。

安装已同步的 Arch 包：

```sh
xrpkg install acl
```

同名原生 `.xpkg` 默认优先；`--prefer-arch` 强制使用 Arch 包。`install` 会从镜像下载 `.pkg.tar.zst`，运行 ABI 守门，发布普通文件和符号链接，并在 SQLite 中记录 `origin = "arch"`。

`sync` 只更新本地索引，不改变签名策略。仍需先用 `xrpkg repo-sign` 签索引，再执行 `xrpkg update`/`install`：

```sh
xrpkg repo-sign <KEY_ID> repo/xrpkg-repo.toml
xrpkg update --config ~/.config/xrpkg/repos.toml
xrpkg install acl
```

### 升级与降级

安装或升级到仓库最新版：

```sh
xrpkg install pkg-a
```

锁定版本：

```sh
xrpkg install pkg-a=1.0
```

允许显式降级：

```sh
xrpkg install pkg-a=1.0 --allow-downgrade
```

没有 `--allow-downgrade` 时，低于已安装版本的目标会在下载前被拒绝。

### 并发操作

会修改目标 Rootfs 或数据库的命令（`install`——含本地 `.deb`/`.rpm`/`.pkg.tar.zst`——以及 `remove`、`--build`、`build-world`、`init`）在打开数据库或触碰文件系统之前获取 `flock(2)` 排他锁。锁身份是“目标 Rootfs + 数据库路径”：

```text
xrpkg install hello --root /mnt/xros --db /mnt/xros/var/lib/xrpkg/local.db
# 相同的 Rootfs/数据库组合：第二个进程立即失败
# 不同的 --root/--db：可以并行
```

冲突进程会打印错误并以非 0 退出，且不写入任何文件。锁文件位于 `$XDG_RUNTIME_DIR/xrpkg/locks`（没有可用运行时目录时用 `/tmp/xrpkg-locks-<uid>`）；可以用 `XRPKG_LOCK_DIR` 覆盖，便于测试和容器。锁不会进入包清单；进程崩溃时由内核释放。只读命令（`list`、`search`、`help`、`version`）不加锁。

### 安装后缓存触发器

事务和数据库提交成功后，xrpkg 每个事务最多重建一次目标缓存：

- 发布或删除的文件涉及 `usr/lib/`、`lib/`、`lib64/`、`usr/lib64/`、`usr/local/lib/`、任意 `*.so`/`*.so.*` 或 `/etc/ld.so.conf*` 时执行 `ldconfig`；
- 涉及 `usr/share/fonts/`、`usr/local/share/fonts/`、`/etc/fonts/` 或 `usr/share/fontconfig/` 时执行 `fc-cache`。

工具取自目标 Rootfs，并在与 hooks 相同的 chroot 沙箱中执行，宿主 glibc 不会改写目标缓存。工具缺失或退出非 0 时只打印 `warning:`，已提交事务保持不变：`ld.so.cache` 与 fontconfig 缓存不在包清单里，可以随时重建。`--no-hooks` 会连触发器一起跳过。

### 缓存清理

```sh
xrpkg clean
```

保留：

- 数据库中当前安装的版本；
- 当前仓库索引中的最新版本。

删除其他缓存 `.xpkg` 及其 `.sig`，并报告包数、签名数和释放空间。

### Rootfs 初始化与 chroot

生成基础配置：

```sh
xrpkg init --root /tmp/xrpkg-root
```

会创建 `/etc/passwd`、`/etc/group`、`/etc/hosts`、`/etc/resolv.conf`、`/etc/nsswitch.conf`、`/etc/ld.so.conf`，以及 `/bin`、`/sbin`、`/lib`、`/lib64` 符号链接。

chroot 测试前需要安装可用的 glibc 和运行库，然后创建设备节点：

```sh
sudo mknod -m 666 /tmp/xrpkg-root/dev/null c 1 3
sudo mknod -m 600 /tmp/xrpkg-root/dev/console c 5 1
sudo chroot /tmp/xrpkg-root /bin/bash
```

### 项目结构

```text
src/
  main.rs        CLI 与命令分发
  abi.rs         ELF GNU 符号版本与 GLIBC 基线校验
  capability.rs  版本解析与包能力约束
  builder.rs     源码配方、沙箱、日志
  installer.rs   暂存、ABI 校验、升级事务
  lock.rs        按 Rootfs 与数据库路径加进程锁
  fs_meta.rs     权限、属主、扩展属性与 PAX 解码
  transaction.rs 原子发布、快照、日志与崩溃恢复
  triggers.rs    安装后 ldconfig / fc-cache 判定与执行
  uninstall.rs   基于数据库的精确卸载与空目录清理
  world.rs       recipes/system.toml 编排（build-world）
  hooks.rs       生命周期 hooks 与 hook 沙箱
  repo.rs        仓库索引、缓存、下载、清理
  download.rs    统一下载与进度条
  ecosystem.rs   生态、需求、能力与版本模型
  provides.rs    provides 索引、ELF SONAME/NEEDED 扫描与依赖解析
  ui.rs          多语言 CLI 输出、表格、帮助与颜色策略
  mirrors.rs     config/mirrors.toml 加载与优先级解析
  sync.rs        Arch core.db 同步与并发入库
  sign.rs        OpenPGP 分离签名
  state.rs       SQLite 状态
  staging.rs     原生/兼容轨道共用的安装暂存目录
  metadata.rs    场景/仓库 TOML 加载
  deps_map.rs    外部依赖与 soname 映射
  rpm_caps.rs    RPM %caps 文本到 security.capability 字节
  solver.rs      玩具求解器（resolvo 对照基线）
  resolvo_solver.rs 依赖求解
  xpkg.rs        .xpkg 读写与安全解包
  compat_*.rs    deb/rpm/arch 兼容轨道
recipes/         LFS 构建配方
config/          仓库配置、依赖映射与 mirrors.toml
tests/           集成测试
repo/            构建产物（已忽略）
var/             本地 SQLite 状态（已忽略）
```

### 配方

| 配方 | 版本 |
|---|---|
| `hello` | 1.0 |
| `zlib` | 1.3.1 |
| `binutils` | 2.42 |
| `glibc` | 2.39 |
| `gcc` | 13.2.0 |
| `linux` | 6.7.4 |
| `bash` | 5.2.21 |
| `coreutils` | 9.4 |

> ABI 守门基线是 `GLIBC_2.44`。当前仓库内的 glibc 配方仍构建 2.39，阶段 34 正在将其更新到 2.44、Linux 配方更新到 7.1.8。`repo/glibc-2.44.xpkg` 不是由这套配方产出的，当前无法从本仓库重建；见 `PROGRESS.md` 的“阶段 34”和“已知差距”。

### 测试

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

当前本地结果：**41 个测试目标、286 个测试通过**。部分测试需要 `unshare`、user namespace、`gpg`、`setcap`（root-only capability 用例）和 `zstd`。

每个测试二进制使用独立的临时 `XDG_CACHE_HOME`，并行运行的测试目标不再共用 `~/.cache/xrpkg`，不会再出现 `Text file busy`（ETXTBSY）冲突。

### 安全模型与边界

`xrpkg` 会校验：

- 仓库索引签名；
- 包签名；
- 包 SHA-256；
- ELF 的 GLIBC 符号版本；
- 归档路径和符号链接目标；
- 删除共享文件前的数据库归属。

构建沙箱隔离 mount 和文件系统视图，但它不是虚拟机，也没有创建独立 network namespace。不要把不可信配方当作安全代码执行。

### 限制

- 尚未达到生产级。
- ABI 基线是 `GLIBC_2.44`；仓库内已提交的 glibc 配方仍构建 2.39，阶段 34 正在更新到 2.44。`repo/glibc-2.44.xpkg` 当前无法从本仓库重建。
- LFS glibc/gcc 配方已包含并验证 configure；完整工具链构建耗时长且依赖硬件。
- 兼容轨道会把外部包连同生态标签记录到同一个数据库，但不会重写其依赖元数据。
- `.deb`/`.rpm` 只支持相对符号链接；绝对目标和 `.deb` 硬链接尚未安装。
- `sync` 不会自动签名仓库；执行 `xrpkg update` 前仍需走既有 `repo-sign` 流程。
- 本阶段只同步 Arch/Pacman 生态，尚未实现 apt/dnf。
- 仓库签名依赖系统 `gpg`。
- 仓库内 `repo/xrpkg-repo.toml` 只索引了 `repo/` 的一部分产物；把它当完整索引前先用 `repo-add` 重新生成。
- 写入 RPM `security.capability` 需要 root 或 `CAP_SETFCAP`；非 root 时 root-only 能力测试会明确跳过。
- 不开放活根安装：`--root /`（包括 `/./`、`//`）会在打开数据库前被拒绝；请挂载目标分区后使用 `--root <挂载点>`。
- 崩溃注入 `XRPKG_TEST_CRASH_POINT` 仅 debug 构建有效，release 为空操作；只读目标盘测试在 root 下会明确跳过（chmod 无法模拟只读）。
- 安装后 `ldconfig`/`fc-cache` 是 best-effort：工具缺失或失败只告警，已提交文件保持不变。
- native provider 默认可以为非 native soname 和文件路径兜底（`native_baseline`）；`--no-native-baseline` 可关闭该兜底。非 native 跨生态替换需要 `--allow-cross-ecosystem-soname` / `--allow-cross-ecosystem-files`，并会打印警告。
- 文件路径依赖只从已安装文件清单和目标 Rootfs 内的一次符号链接解析中查找；仓库候选没有文件清单，不能满足文件路径依赖，也不会做全盘扫描。
- 兼容轨道版本比较按 Debian dpkg、RPM `rpmvercmp` 和 Arch pacman vercmp，支持 Debian/RPM 的 `~`、RPM 的 `^`、epoch、revision 和字母段；Arch 只在两侧都有 pkgrel 时比较 pkgrel；native `.xpkg` 仍使用点分十进制。空版本、非数字 epoch、`Any` 生态版本比较和 RPM rich dependency 仍 fail-closed。
- 仓库索引只接受 v2；v1 索引会报错并提示重新运行 `xrpkg sync`。Arch 条目必须带 `depends_raw`/`provides`（空列表合法）。重新 sync 会重建索引，旧 Arch 条目被替换而不是合并。
- 包身份现在是 `(ecosystem, name)`；旧单主键数据库自动迁移，未知 origin 会中止迁移并保留旧库。
- 别名约束只做同方向求交；上下界混合和矛盾的 `=` 约束 fail-closed。legacy `[mappings]`、v1 索引和旧 sync 路径已移除，只接受 `[arch.aliases]`/`[deb.aliases]`/`[rpm.aliases]`。

[English](#english)