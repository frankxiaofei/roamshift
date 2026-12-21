# Roamshift 协议 v1

前缀 `/v1`。时间使用带时区的 RFC 3339。ID 为不透明字符串。未知字段拒绝。载荷不得携带凭据原文。

双侧校验：

- 调用方用真实进程生成请求，再交给 `roamshift-protocol validate <kind>`。
- 服务与执行器复用 `roamshift_protocol::validate`。

## 消息种类

| kind | 用途 |
| --- | --- |
| `create_agent` | 提供方提交能力草稿 |
| `publish` | 平台发布不可变版本 |
| `register` / `register_response` | 执行器注册与会话代次 |
| `heartbeat` | 续期观测，不能扩大许可 |
| `resolve` / `resolve_response` | 推荐选路，四种结果 |
| `submit` | 托管受理 |
| `claim` / `envelope` | 认领与执行信封 |
| `report_read` / `report_write` | 只读产物或写回执 |
| `event` | 任务增量事件 |
| `schedule` / `handoff` | 计划与触发权交接 |

推荐结果不是执行授权。`latest_local` 资源必须保持 `local_only`。只读成功需要可核验产物摘要，写成功需要下游回执。同一能力版本发布后不可原地改写，该约束由后续注册存储落实。

错误只返回 `code`、`field`、`public_reason`、`recovery`。
