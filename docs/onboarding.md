# Roamshift 接入说明

这份说明给需要自己接执行器的团队。控制面只接受已登记的能力版本。客户端代码在 `sdk/python/roamshift_client.py`，只用标准库发真实 HTTP，不走模拟服务。

## 准备

1. 拿到测试或试点环境的控制面地址，例如集群内的 `http://roamshift-control:7480`。
2. 把调用令牌放进环境变量 `ROAMSHIFT_TOKEN`，不要写进仓库或日志。
3. 确认要领取的能力已经发布，并且当前执行器环境已绑定该能力。

## 执行器循环

```python
import os
import time
import uuid
from roamshift_client import Client

client = Client(os.environ["ROAMSHIFT_CONTROL"], os.environ["ROAMSHIFT_TOKEN"])
registered = client.register(
    start_id=uuid.uuid4().hex,
    capability_versions=["file.measure@1"],
    environment="linux",
)
executor_id = registered["executor_id"]
epoch = registered["session_epoch"]
seq = 1

while True:
    client.heartbeat(executor_id, epoch, seq)
    seq += 1
    assignment = client.claim(executor_id, epoch)
    if assignment:
        client.ack(assignment, seq=1)
        # 在这里执行真实工作。超过大约 15 秒时继续 heartbeat 和 renew。
        client.renew(assignment, seq=2)
        client.complete(
            assignment,
            artifact_digest=assignment["input_digest"],
            lines=0,
            bytes_=0,
        )
    time.sleep(1)
```

退出前调用 `client.drain(executor_id)`。排空后这个执行器不能再领取新任务。

## 调用方查回

提交任务后如果没拿到响应，用原来的幂等键查回：

```python
task = client.get_task_by_key("order-123")
```

还没被领取的任务可以按当前 `state_version` 取消：

```python
client.cancel(task["task_id"], task["state_version"], reason="user-cancel")
```

## 约束

- 同一 `start_id` 重复注册会保留会话代次。进程重启后换新的 `start_id`。
- 心跳序号必须递增。
- 领取成功后先 `ack`，再开始工作。租约默认 90 秒，长任务要续租。
- 执行失败时调用 `client.fail(assignment)`。前两次失败后任务回到队列，第三次失败后任务结束为 failed。
- 迟到的完成不能覆盖已经重派的尝试。
- 桌面本地能力不要交给云端执行器领取。
