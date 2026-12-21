# 授权测试资源清单

记录时间：2026-12-21。只核对本仓库与本次明确允许检查的本机工具，未读取其他项目、私有配置或凭据，未切换 Docker 全局上下文，未访问生产。

| 资源 | 实测 | 结论 |
| --- | --- | --- |
| Git 分支 | `codex/roamshift-delivery` @ `0bf300d`，工作树干净 | 可用 |
| Rust | `rustc 1.97.1`，`cargo 1.97.1` | 可用 |
| Python | `3.11.15` | 可用 |
| 本机 Docker 上下文 `kiri` | 端点 `unix:///Users/lixiaofei/.kiri/run/docker.sock`，引擎 Kiri 27.5.1 | 可用，仅作本机容器，不算独立远端 |
| 镜像 `alpine:3.20`（kiri） | `sha256:ab3fe4defd29ba6231229a4d41440ac8bde8218e85870e53876277faa24b35c4` | 可用 |
| Docker 上下文 `desktop-linux` | 守护进程未运行 | 不使用 |
| 本机 PostgreSQL | 宿主无 `psql`/`postgres` | 宿主缺口 |
| kiri 上的 PostgreSQL 镜像 | 已拉取 `postgres:16-alpine` `sha256:24fe5bafb6d4221d3e1f3cbce9e5f8059c401219a5b02eb2ac84307a1b2be967` | 仅本机容器，不算独立云数据库 |
| 独立 Linux 主机 / SSH Docker | 未提供获准主机名或上下文 | BLOCKED |
| 两套隔离测试账号 | 未提供 | BLOCKED |
| 对象存储 | 未提供 | BLOCKED |
| 可撤销模型/连接器授权 | 未提供专用测试授权 | BLOCKED |
| Hermes CLI | `Hermes Agent v0.16.0` 在 PATH 中 | 二进制存在；未读取配置，未跑 `--hermes` |
| Pi | 不在 PATH | BLOCKED |
| dsh | 不在 PATH | BLOCKED |
| Kubernetes | 本机 `kubectl` 存在，当前上下文名为 `itai-test` | 未授权用于本项目，不访问 |
| 独立测试集群双副本 | 未提供 | BLOCKED |
| 清理权限 | 可删除本轮 kiri 容器与本仓库临时目录 | 仅限本次专用资源 |

本地开发可继续。凡依赖独立主机、第二租户、对象存储、可撤销授权、真实模型调用、Pi/dsh 或 24 小时墙钟的验收，在补齐上表缺口前记为 BLOCKED，不计入通过。
