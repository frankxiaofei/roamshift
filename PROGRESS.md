# Roamshift 实施进度

分支：`codex/roamshift-delivery`  
交接提交：`0bf300d`  
日志目录：`.roamshift-logs/`（不入库）

## 当前状态

- 已完成：基线核对、PR-01 工作区拆分与真实回归、T001 资源清单、T003 runner。
- 进行中：按依赖推进 PR-02 及后续可本地实现部分。
- 未宣称：E01–E13、24+1、独立远端、双副本、Pi/dsh。

## 基线（改代码前）

- 命令：`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo build --locked`、`python3 tests/live.py --context kiri`
- 退出码：全部 0
- 证据：`.roamshift-logs/baseline-20261221T065837Z/`
- 实测：本机 Darwin arm64 与 kiri Alpine Linux aarch64 对当时 `Cargo.lock` 均为 114 行 / 2870 字节；定时任务 `604854d1ba0c4387b21ce24f98c3e67d` 重启后 `recovered`，容器已删除。
- 说明：kiri 容器与提交端同宿主，不计为独立云主机。

## PR-01 / T004

变更：
- 根包保留 CLI 与 `roamshift::{router,directory}` 导出。
- 新增 `crates/core`（`roamshift-core`）承载纯选路规则。
- CI 改为 `--workspace`，并增加 `cargo test --locked --workspace`。
- 增加真实库测试与 CLI 兼容测试。无 Mock。

测试证据（`.roamshift-logs/pr01-20261221T065934Z/`）：
- `cargo fmt --check` → 0
- `cargo clippy --locked --workspace --all-targets -- -D warnings` → 0
- `cargo test --locked --workspace` → 0（CLI 3 + placement 4）
- `cargo build --locked --workspace` → 0
- `python3 tests/live.py --context kiri` → 0
- 锁文件更新后输入变为 124 行 / 2999 字节，两端独立 `wc` 一致；任务 `b3a9c4260a8e440ca6d506bc384f06a7` 已清理。

## T001

见 `docs/test-resources.md`。独立主机、第二租户、对象存储、可撤销授权、Pi、dsh、获准集群为 BLOCKED。

## T003

新增 `tests/live/runner.py`：真实依赖检查、run_id、完整日志、PASSED/FAILED/BLOCKED/NOT_RUN 汇总、容器残留检查。缺 Docker Unix socket 或镜像时 live 项返回 BLOCKED，退出码 2。

实测：`python3 tests/live/runner.py --context kiri` → 退出码 2（因独立 Linux 与 PostgreSQL 记 BLOCKED，不是失败）。run_id `f0b22842e0d64b708aab1af70b6f13c9`，PASSED 7 / FAILED 0 / BLOCKED 2 / NOT_RUN 1。live 任务 `b9045f2ab59242419a61eb2171521689` 结果 124/2999 并已删除容器。日志：`.roamshift-logs/runner-f0b22842e0d64b708aab1af70b6f13c9/`。

## 阻塞

- 无独立 Linux 主机，E01 的“独立 Linux 进程”不能用本机容器替代。
- 无 PostgreSQL，PR-04 及之后的持久化验收待真实数据库。
- 无第二租户、对象存储、可撤销授权。
- 未跑 Hermes 模型调用；Pi、dsh 不在 PATH。
- `itai-test` kube 上下文未授权，不使用。
- 24 小时墙钟验收尚未开始。

## PR-02 / T002

变更：
- 新增 `crates/protocol` 与二进制 `roamshift-protocol validate <kind>`。
- 覆盖注册、心跳、选路、托管、认领、信封、回执、事件、计划和交接。
- 调用方 `examples/protocol_client.py` 用真实 `Cargo.lock` 摘要和当前时钟生成请求，再交给校验进程。
- `examples/placement.py` 按 `CARGO_TARGET_DIR` 查找 CLI，避免测到过期二进制。

测试证据：
- `.roamshift-logs/pr02-rebuild-20261221T070203Z/`：fmt/clippy/test/build 均为 0；protocol client 0；live 0。任务 `a481a65b393d4d1c9e81e5dfe86ab9a9`，输入 182 行 / 4425 字节。
- `.roamshift-logs/pr02-retarget-20261221T070241Z/`：路径修正后 protocol client 与 live 再次为 0。
- 协议单元测试 5 项通过，含拒绝未知字段、Bearer 证明、latest_local 外发快照、无执行器的 selected、无产物的只读成功。

说明：T010 的注册表迁移依赖真实 PostgreSQL，留到 PR-04/PR-06。

## PR-03 / T004 服务入口

变更：
- 新增 `crates/control` 与 `roamshift-control`。
- 默认绑定 `127.0.0.1:7480`，拒绝非本机地址。
- `/healthz`、`/readyz`、`/v1/health`，响应带 `x-request-id`。
- SIGTERM/Ctrl-C 优雅退出。

测试证据（`.roamshift-logs/pr03b-20261221T070403Z/`）：
- fmt/clippy/test/build 均为 0
- `python3 tests/live/control_boot.py` → 0：真实进程监听、health/ready 200、拒绝 `0.0.0.0`、SIGTERM 退出 0
- 既有 live 与 protocol client 仍为 0

## PR-04 / T005

变更：
- `migrations/001_base.sql` 与 `.down.sql`
- `crates/control/src/db.rs`：连接、事务、`SELECT now()`、升级与回退
- `roamshift-control migrate up|down`
- 配置 `DATABASE_URL` 后就绪检查探测真实数据库

测试证据（`.roamshift-logs/pr04c-20261221T070815Z/`）：
- 在 kiri 拉取 `postgres:16-alpine` `sha256:24fe5bafb6d4221d3e1f3cbce9e5f8059c401219a5b02eb2ac84307a1b2be967`
- `python3 tests/live/postgres_migrate.py` → 0：空库升级、写入租户、数据库时钟、回退删除 `tenant`、再次升级恢复
- 本机容器 PostgreSQL 只证明本地持久化，不算独立云数据库
- clippy/test/build/control_boot/live 均为 0

清理：迁移测试容器已删除。手工拉起的 `roamshift-pg-e0e9547c71ff` 随后删除。

## PR-05 / T006 T007 起步

变更：
- `migrations/002_identity.sql`：principal、device_binding、private_object、auth_audit
- Bearer 令牌只存摘要；跨租户读取返回 404 并写拒绝审计
- 两个本机 `roamshift-control` 进程共享同一 PostgreSQL

测试证据（`.roamshift-logs/pr05b-20261221T070951Z/`）：
- `python3 tests/live/auth_isolation.py` → 0
- 所有者可读 `obj-a`，另一租户 404，缺令牌 401，设备绑定隔离
- 停掉一个副本后另一副本 `/readyz` 为 ready，对象仍可查
- 独立测试集群与两套正式隔离账号仍 BLOCKED

## PR-06 / T010 T011 起步

变更：
- `migrations/003_registry.sql`：agent、capability_release、executor、binding，发布后摘要不可改
- 创建草稿、发布、排空、注册、列表、跨租户不可见
- 同一 `start_id` 注册幂等

测试证据：
- `.roamshift-logs/pr06-20261221T071107Z/` 首次注册通过，但不可变校验 SQL 写坏，不能作为证据
- `.roamshift-logs/pr06b-20261221T071129Z/registry.log`：修正后真实 `UPDATE` 被触发器拒绝，两个本机进程注册成功
- 独立 Linux 主机仍 BLOCKED，本机 sleep 进程不算独立节点

## PR-07 / T011 T014 起步

变更：
- 心跳按会话代次和递增序号更新 `last_seen_at`
- 重放序号与旧代次被拒绝
- 目录只列出数据库时间 45 秒内仍有心跳的实例
- 同环境新 `start_id` 重连提升代次

测试证据（`.roamshift-logs/pr07-20261221T071200Z/`）：
- registry 仍通过，两个执行器 ID 不同
- `python3 tests/live/heartbeat.py` → 0：真实等待 46 秒后实例离开目录，重连代次 1→2，旧心跳被拒
- `cargo test --locked --workspace` → 0

## PR-08 / PR-10 局部

变更：
- 新增 `crates/worker`：探测真实 `wc`/`uname`，出站注册并立即心跳
- `POST /v1/routes/resolve` 只从本租户在线目录构造候选，推荐不建任务

测试证据（`.roamshift-logs/pr08-10b-20261221T071506Z/`）：
- clippy/test/build/live 均为 0
- `python3 tests/live/worker_resolve.py` → 0：桌面 worker 注册并心跳，快照与 latest_local 都选中该执行器
- Alpine `wc` 探针成功，但容器无法访问 Mac 上的控制端口；`aarch64-unknown-linux-musl` 交叉链接失败。Linux 执行器注册记 BLOCKED

## PR-12 / PR-13 最小切片

变更：
- `migrations/004_runtime.sql`：task、step、attempt、task_event，活动尝试部分唯一
- 提交任务、同键复用、异载荷 409
- 桌面 worker 认领后对本机 `Cargo.lock` 跑真实 `wc -lc` 并回报

测试证据：
- `.roamshift-logs/pr12c-20261221T071643Z/dispatch.log`：任务成功，计数与独立 `wc` 一致
- `.roamshift-logs/pr12d-20261221T071705Z/`：resolve 未创建任务；迁移含 004；原 live 回归通过
- 锁文件现为 2601 行 / 63744 字节，以当次独立 `wc` 为准

## 尚未完成

- PR-09 独立 Linux Worker 注册与 E01/E02
- SSE、双副本租约竞争、故障接管、调度交接、产物存储、Skill、连接器、沙箱
- PR-26–30 SDK 与 Hermes/Pi/dsh 24+1
- E01–E13 全部未宣称通过
- 独立主机、第二正式账号、对象存储、可撤销授权、Pi、dsh、24 小时墙钟仍缺

## 下一步

1. 提交任务派发切片。
2. 解决 Linux 执行器到控制面的真实网络路径。
3. 继续租约过期、SSE 与调度。
