# Roamshift

**合上电脑后，Agent 的哪些工作还能继续？**

[English](README.md) · [真实运行记录](https://github.com/frankxiaofei/roamshift/actions/workflows/live.yml) · [选路协议](docs/placement.md) · [24 小时验收计划](docs/roadmap.md)

同样是明早 9 点出报告，如果今晚这版文件就够用，可以提前把获准的快照交给云端。如果必须读取明早桌面软件里的最新数据，电脑离线时就应该等待，并告诉用户缺什么。

Roamshift 希望让 Hermes、Pi、dsh 等现有 Agent 按任务需要选择本机或云端。用户决定允许使用哪些资料、需要哪个时点的数据，系统负责选执行环境。

## 跑一次真实交接

在 macOS 或 Linux 上准备 Rust 1.85 及以上、Python 3.10 及以上和通过 Unix 套接字连接的 Docker。

```sh
cargo build --locked
docker pull alpine:3.20
python3 tests/live.py --context "$(docker context show)"
```

测试用仓库里的 Cargo.lock 做输入。普通统计留在本机，需要隔离的 Linux 环境时交给容器。没有满足全部要求的执行器时不选择任何执行器，不擅自放宽条件。

提交进程退出后，测试在到点前强停并重启容器。到点后两个进程竞争同一份任务，只有一个拿到执行权。完成后再重启，检查能否读回原始回执。脚本会清理本次容器。

配置好独立的 Hermes CLI 后，可在最后一条命令末尾追加 `--hermes`。这会产生真实模型调用，可能计费。建议使用关闭工具的独立配置。传给本机 Hermes 的提示词只包含统计数字和计算要求。一次实测统计到 114 个换行符、2,870 字节，Hermes 返回每行 25.18 字节，与独立计算一致。

[GitHub 托管的 Linux 实测](https://github.com/frankxiaofei/roamshift/actions/runs/50723512432)也通过了两次重启和回执校验。该测试不调用 Hermes，不使用模型凭据。

## 能力边界

本机 Docker 会随电脑一起休眠。上面的实验验证了提交进程退出和同一容器重启后的行为。要脱离本机，可参考[独立 SSH 主机操作说明](README.md#try-a-separate-host)。这一远端路径仍需独立实测。

当前定时器只执行一次只读统计，回执保存在容器内。Hermes 在本机读取已核验的数字。云端持久调度、授权资源分发、Pi 和 dsh 适配、连续 24 小时离线验收仍在计划中。
