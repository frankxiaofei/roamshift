# 真实环境验证记录

本文只登记已经实际跑过的结果。未运行、缺权限或只做了局部联调的条目，一律不记为通过。原始 24+1 / E01–E13 全量验收仍未完成。

环境：`itai-test` / `hdec-llm` 专用资源，控制面 NodePort `http://10.215.149.74:17480`。未改现有业务 Deployment。未把本机旧 smoke 进程计入通过。

## 2026-12-25 测试环境

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| 控制面健康检查 | 通过 | 两个副本 `GET /healthz` 返回 200 |
| 执行失败后交回租约 | 通过 | `tests/live/fail_ops.py`，任务 `task-9f092d9571db422db6b8bc949a33e841`，迟到完成 409 |
| 连续失败三次后任务结束 | 通过 | 任务 `task-45aff09df66743e8b337efcf67bc5905`，第三次失败后状态 `failed` |
| 按键查回、取消、确认、续租 | 通过 | `tests/live/task_ops.py`，取消 `task-a600071118194676b0b0de18400a6341`，续租 `task-387f15fde5e44fa2aff44508c7d42538` |
| 集群文件计量、重复提交、事件续读 | 通过 | `tests/live/dispatch_cluster.py`，任务 `task-63bf38c7c2bd4708960f81d8d178a83c`，事件 `[1,2,3,4]` |
| 租约过期后旧结果不能覆盖 | 通过 | `tests/live/lease_cluster.py`，任务 `task-3dcdcf44359c4233b5cf17ecac5ce9c9`，迟到完成 409 |
| 双副本竞争同一租约 | 通过 | `tests/live/replica_claim.py`，任务 `task-6c4f92ca9afd402d8dd0b7a4d602a7ca`，一方 200、一方 204 |
| 双副本按键查回 | 通过 | 任务 `task-52f1eb2b95954864a8705c2a000e5df3` |
| Python 客户端注册、领取、续租、回报、排空 | 通过 | `tests/live/sdk_ops.py`，任务 `task-42058982281248b8b4eed285687fe913` |
| 计划暂停、编辑、恢复、取消、交接 | 通过 | `tests/live/schedule_ops.py`，计划 `sch-732a947e9e824668a5a909000ddbd3be` |
| 数字伴飞本机执行器重新上线 | 通过 | `banfei` 执行器 `exec-8b0d85392755434280940943a0d7c8da`，会话代次 247 |
| 工作区测试 | 通过 | `cargo test --locked --workspace`，`cargo clippy --locked --workspace --all-targets -- -D warnings` |

## 2026-12-23 测试环境

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| Hermes 短问答 | 通过 | 任务 `task-1ec7f8524ccf497abc2a6a3f7b0f8b1c`，回答 `pong`，事件含 `acked` |

## 未计入通过

- E01–E13 全量规程
- 数字伴飞可见窗口自动路由复测（客户端已重新打开，本次未完成可见提问核对）
- Pi、dsh、24 小时长跑
- Skill、连接器、外部写入
- 按次 Kubernetes Job
- 负载、停副本回退演练

## 专用资源

- Pod：`roamshift-pg`、`roamshift-control`、`roamshift-control-b`、`roamshift-linux-worker`、`roamshift-hermes`
- Service：`roamshift-control`、`roamshift-control-nodeport`
