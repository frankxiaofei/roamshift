<h1 align="center">Roamshift</h1>

<p align="center"><strong>同一个 Agent，按任务选择本机或云端。</strong></p>

<p align="center">
  Roamshift 是一个用 Rust 编写的任务路由库和命令行工具，帮助 Agent 为每个任务选择执行环境。<br>
  让任务尽量靠近数据，在需要时使用云端。两边都跑不了，也能说清原因。
</p>

<p align="center">
  <a href="#快速开始"><b>快速开始</b></a> ·
  <a href="docs/placement.md">选路协议</a> ·
  <a href="docs/roadmap.md">24 小时验收计划</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml"><img src="https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml/badge.svg?branch=main" alt="Linux 真实环境测试"></a>
</p>

## 合上电脑，明早 9 点的报告还能交吗？

取决于你要用哪一版表格。

- **用今晚导出的这版。** 如果用户允许这份快照离开电脑，就可以在离线前把它交给一台持续在线的云端机器。
- **用明早 9 点的最新版。** 如果只有原来那台电脑能读取桌面软件里的实时数据，拿昨晚的快照交差就错了。Agent 应该说明缺少什么，在期限允许时等待原机上线。

用户最清楚哪一版数据才有用，运行时知道哪些机器能拿到它。**Roamshift 把两边的信息放在一起，判断这次任务可以在哪里执行。** 用户无需每次都先选本机或云端。

> **当前是原型阶段。** 已有 Rust 选路库、Docker 单次定时任务和本机 Hermes 示例。上面的晨报是目标场景。云端持久调度、Agent 离线托管、Pi 和 dsh 适配仍在[开发计划](docs/roadmap.md)中。

## 为什么值得做成一层公共基础设施？

调度器知道任务**何时触发**，Agent 知道**要做什么**。即便每天执行同一条指令，每次到点时，设备、文件和授权状态都可能不同。**此刻哪台机器有权限，也有能力完成这件事？**

| 实际情况 | Roamshift 如何判断 |
| --- | --- |
| 只有一台电脑装了指定软件 | 把软件列为必需能力，或直接绑定设备。即使偏好云端，也不能放宽这些要求。 |
| 机器离线，或模型授权已失效 | `decide-live` 要求执行器在过去 60 秒内通过检查。如果检查记录过期、缺失或显示失败，Roamshift 会排除该执行器并说明原因。 |
| 多台机器都能做 | 优先选择需要传输数据最少的执行器。文件已在本机时，可以省掉一次上传。 |
| 没有机器符合要求 | 返回 `selected: null` 和逐项判断结果。上层可以据此等待、申请授权或告知用户任务已超时。 |

假设你已经给 Hermes 接了一个 Linux 执行器，接下来想让 Pi 也用它。只要 Pi 的适配器能描述任务、提供同样的执行器信息，就能复用已有的选路规则。将来调整选路优先级或健康检查的有效期，也只需改一处。两个 Agent 各自保留原来的规划、记忆和工具调用方式。

选路只需要元数据。**在发送文件、启动模型调用之前，就能先决定要不要把任务交出去。**

## 一份文件，三次选路

[真实环境示例](tests/live.py)探测了本机和一个禁网的 Linux 容器。输入文件始终相同，只改变任务对执行环境的要求。

![普通统计留在本机，要求 Linux 隔离环境时选容器，同时要求 local 和 isolated 时两边都不选。](docs/assets/placement.zh-CN.svg)

这里的 `wc` 用于统计换行符和字节数。适配器只给本机标记了 `local`，只给容器标记了 `isolated`。第三次没有执行器同时满足这两个条件。Agent 可以据此告诉用户任务卡在哪里，避免悄悄放宽限制。

## 快速开始

准备一台 macOS 或 Linux 机器，安装 Git、Rust 1.85 及以上、Python 3.10 及以上，并启动通过 Unix 套接字连接的 Docker。默认测试无需模型凭据。

```sh
git clone https://github.com/frankxiaofei/roamshift.git
cd roamshift
cargo build --locked
docker pull alpine:3.20
python3 tests/live.py --context "$(docker context show)"
```

完成三次选路后，脚本会提交一个 15 秒后执行的任务。提交进程退出，测试脚本在到点前强停并重启容器。任务完成后再启动一次容器，检查上一次的结果能否读回。测试结束后会自动清理容器。

| 验证内容 | [GitHub 托管 Linux 上的实测结果](https://github.com/frankxiaofei/roamshift/actions/runs/50723651073) |
| --- | --- |
| 本机与容器分别统计同一份 `Cargo.lock` | 两边都得到 114 个换行符、2,870 字节 |
| 两个进程同时争取执行权 | 一次 `claimed`，一次 `skipped`，一次 `completed` |
| 完成后再次启动同一容器 | `recovered` 读回了原始时间戳和统计结果 |

这证明提交进程退出后，执行器仍能继续工作。本机 Docker 也会随电脑休眠。删除容器会丢失回执，防止并发重复执行的机制也只在同一容器内生效。

### 接入本机 Hermes

如果已配置 Hermes CLI，可让它根据回执计算平均每行的字节数。这一步会真实调用模型，可能计费，建议使用关闭工具的独立配置。

```sh
python3 tests/live.py --context "$(docker context show)" --hermes
```

[Hermes 适配器](examples/hermes_report.py)只把两个核验过的数字和计算要求交给本机 CLI。文件内容不会进入提示词，容器也拿不到 Agent 的凭据。一次 macOS arm64 实测中，Hermes CLI 0.16.0 返回**每行 25.18 字节**，与独立核算一致。GitHub CI 不调用模型。

<details>
<summary><b>通过 SSH 把任务交给另一台机器</b></summary>

准备可信的 SSH Docker 上下文，将其名称赋给 `SSH_CONTEXT`，确保远端已有 Alpine 3.20 镜像。[提交脚本](examples/scheduled.py)只传输锁文件、校验值和固定的执行脚本，不挂载项目目录。定时器以远端机器的时钟为准。

```sh
python3 examples/scheduled.py submit --remote --context "$SSH_CONTEXT" --delay 300
```

将提交事件返回的 `job` 值赋给 `JOB`。到点后查看日志，任务结束后删除容器。

```sh
python3 examples/scheduled.py status --remote --context "$SSH_CONTEXT" --job "$JOB"
python3 examples/scheduled.py remove --remote --context "$SSH_CONTEXT" --job "$JOB"
```

Docker 访问权限很高，请使用可信主机和镜像。GitHub 的 Linux 测试使用本机 Docker 套接字，SSH 路径仍需独立验证。

</details>

## 如何接入自己的 Agent

Rust 项目可以直接调用 [`Query::decide`](src/router.rs)，其他语言可以通过标准输入输出调用 CLI。[Python 适配器](examples/placement.py)展示了完整流程。

1. **描述任务。** 受信任的适配器提供账号、允许使用的执行器、必需工具、设备绑定和剩余时间，探测各执行器并估算传输量和耗时。
2. **请求选路。** 刚完成探测时，向 `roamshift decide` 输入 JSON。如果使用带时间戳的健康检查记录，则调用 `roamshift decide-live`。两者都通过标准输出返回 JSON。
3. **处理结果。** 适配器将任务交给选中的执行器，或处理没有匹配项的情况。身份认证、权限校验、重试和结果交付由调用方负责。

要求 Linux 隔离环境时，实测返回的结果明确指出本机缺少必需能力。

```json
{
  "selected": "container",
  "assessments": [
    { "id": "desktop", "reason": "missing_capability" },
    { "id": "container", "reason": "eligible" }
  ]
}
```

[选路协议](docs/placement.md)列出了请求字段、排除原因和排序规则。权限和健康检查结果必须由可信调用方提供。

## 怎样才算 Agent 能全天候工作？

我们准备让 Hermes、Pi 和 dsh 分别完成同一场测试。电脑离线一整天，每小时对获准快照执行一次任务。验收要求是 **24 份结果全部按时交付，零漏跑、零重复交付**。另设一项必须读取本机实时文件的任务，确认它仍绑定原机，并能解释等待原因。

为此，云端需要持久保存调度计划，执行端需要按版本取得技能、按授权使用连接器。即使更换执行器，系统也要能查到原来的回执。具体步骤见[逐个 Agent 的验收计划](docs/roadmap.md)。

[你最想让 Agent 在夜里替你完成什么？](https://github.com/frankxiaofei/roamshift/issues) 欢迎说说任务需要哪些输入，哪些资料必须留在原机。
