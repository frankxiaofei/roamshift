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

## 下一步

1. 提交 PR-03。
2. 在 kiri 准备专用 PostgreSQL 后做 PR-04。
3. 继续身份、注册与后续 PR。
