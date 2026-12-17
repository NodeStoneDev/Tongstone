# 通石 Tongstone

> **已归档**：Tongstone 已并入 [NodeStoneClient](https://github.com/NodeStoneDev/NodeStoneClient) 0.4.0，不再作为独立项目维护。请改用 NodeStoneClient 内置的 `nodestone matrix` 子命令；用法与选项见 [吞吐矩阵文档](https://github.com/NodeStoneDev/NodeStoneClient/blob/main/docs/matrix.md)。本仓库现有源码与 Releases 仅作历史保留。
>
> 原 `tongstone <子命令>` 直接对应 `nodestone matrix <子命令>`（`info`、`list`、`files`、`run`），参数保持兼容；`--work-dir` 的默认目录改为 `nodestone-matrix-work`，也可用 `--work-dir` 或环境变量 `NODESTONE_MATRIX_WORK` 覆盖。

Nodestone 分发链路的速度矩阵测试器。

一个问题：**让 Mojang 官方源和 bmclapi 镜像同时参与，下载到底会不会更快？并行度开多大才合适？**

Tongstone 用同一批文件跑遍 24 个组合，用数字回答,而不是靠感觉。

```
                仅官方源      仅镜像       综合
普通下载 1 线程     ·            ·            ·
    32 线程         ·            ·            ·
    64 线程         ·            ·            ·
   128 线程         ·            ·            ·
Nodestone 3         ·            ·            ·
         32         ·            ·            ·
         64         ·            ·            ·
        128         ·            ·            ·
```

## 两种引擎

| 引擎 | 说明 | 并行度旋钮 |
| --- | --- | --- |
| `plain` | 普通并行 HTTP 下载器，每线程一条连接。这是「一般下载器」的基线 | 线程数 |
| `ns` | Nodestone SDK，即带 NCP web seed 扩展的 libtorrent | 并发 web seed 连接数 |

`ns` 的 3 那一档特意保留：它是 libtorrent 的默认值，所以那一列等于「没打过补丁的客户端会怎样」。

## 用法

```bash
# 看看链的是哪个 SDK
tongstone info

# 列出清单里的种子
tongstone list --long

# 看看某个种子的文件怎么映射到源
tongstone files minecraft-1.0-full

# 跑完整 24 格矩阵
tongstone run minecraft-1.0-full

# 只跑普通下载器，只跑官方源
tongstone run minecraft-1.0-full --engine plain --sources origin

# 先看看会跑哪些格子
tongstone run minecraft-1.0-full --dry-run

# 抽样，控制单次耗时
tongstone run minecraft-1.20-full --max-files 200 --rounds 3

# 出 JSON，方便进 CI 或画图
tongstone --json run minecraft-1.0-full --out report.json
```

输出长这样：

```
minecraft-1.0-full: 487 files, 51.3 MiB
cell                       rate   seconds       files skipped
----------------------------------------------------------
plain-1-origin       58.2 KiB/s      17.0       40/40       0
plain-32-origin      0.34 MiB/s       2.8       40/40       0
ns-3-origin          0.17 MiB/s       5.7       40/40       0
ns-128-origin        0.65 MiB/s       1.5       40/40       0
...

engine      level     origin       best     gain
------------------------------------------------
ns-128                  0.65       0.65    1.00x
```

后面的 `gain` 表才是重点：它是「该并行度下最好的源组合」相对「仅官方源」的倍数。

## 两个诚实的细节

**镜像覆盖不到的文件会被单独计数，不算失败。** `ns-mirrors` 只覆盖部分主机，比如 `piston-data.mojang.com` 就没有镜像。`--sources mirror` 时这些文件根本拿不到，把它们记成失败等于在比较两个不同的文件集。所以表里有一列 `skipped`，`files` 列的分母是实际尝试的数量。

**限速很低的格子会显示 KiB/s。** 两位小数的 MiB/s 会把任何低于 10 KiB/s 的结果显示成 `0.00`，看起来像 bug 而不像测量值。

## 安装

### 预编译二进制

到 [Releases](https://github.com/NodeStoneDev/Tongstone/releases) 下载对应平台的包，解压即用，原生依赖已经全部打包：

- `tongstone-<版本>-windows-x64.zip`
- `tongstone-<版本>-linux-x64.tar.gz`

Windows 和 Linux 都自带 SDK 的共享库闭包，不需要额外装东西。包里没有 CA 证书文件：自 SDK 0.2.0 起 TLS 校验走系统信任库，所以系统时间不对或系统根证书被裁过才会握手失败。

### 从源码

需要 Nodestone SDK 的原生层（头文件 + 库 + 依赖闭包）。两种方式：

```bash
# 从 SDK 的预编译包
export NODESTONE_SDK_DIR=/path/to/nodestone-native-linux-x64
cargo build --release
```

或者把 [NodeStoneClient](https://github.com/NodeStoneDev/NodeStoneClient) 放在同级目录，`nodestone-core` 会直接复用它的 crate：

```
Client/
├── NodeStoneClient/    # 提供 nodestone-core / nodestone-sys
└── Tongstone/          # 本仓库
```

## 参数

| 参数 | 说明 |
| --- | --- |
| `--work-dir` | 缓存、下载和报告的位置，默认 `tongstone-work` |
| `--json` | 输出机器可读 JSON |
| `--rounds N` | 每格跑几轮，报告取最好的一轮 |
| `--engine plain\|ns` | 只跑指定引擎，可重复 |
| `--sources origin\|mirror\|both` | 只跑指定源组合，可重复 |
| `--max-files N` | 最多测多少个文件，按步长均匀抽样 |
| `--max-bytes N` | 最多测多少字节 |
| `--timeout S` | 单格超时秒数，默认 600 |
| `--keep` | 保留每格下载的文件 |
| `--out FILE` | 报告写入文件，`.json` 结尾写 JSON |
| `--dry-run` | 只打印会跑的格子 |

## 抽样为什么要按步长

Minecraft 的版本种子是「几百个大库 + 几千个小资源」的混合。取前 N 个等于只测小文件，测出来的数字和真实体验无关。`--max-files` 因此先按路径排序再均匀跨步取样，保证大文件和小文件都进样本。

## 相关

- [NodeStoneSDK](https://github.com/NodeStoneDev/NodeStoneSDK) — 协议实现与 C ABI
- [NodeStoneClient](https://github.com/NodeStoneDev/NodeStoneClient) — 命令行客户端与守护进程
- [libtorrent-ns](https://github.com/NodeStoneDev/libtorrent-ns) — 带 NCP web seed 扩展的 libtorrent

## 许可

Apache-2.0
