<div align="center">

<img src="app_icon.png" alt="RedisRust" width="96" height="96" />

# RedisRust

**中文 Redis 桌面客户端，支持多 DB 内存分析、Key 内容搜索和 Stream 消费排查。**

[项目来源](#项目来源) · [新增与改进](#新增与改进) · [使用示例](#使用示例) · [实测数据](#实测数据) · [从源码运行](#从源码运行) · [更新日志](CHANGELOG.md)

</div>

## 项目来源

RedisRust 基于 Ngô Minh Đức 的 [Redis Manager](https://github.com/minhduc2001/redis-manager) 二次开发。当前 `main` 分支使用 **Rust + Tauri 2 + Svelte 5 + TypeScript**，通过系统 WebView 显示界面。应用标识、已保存的连接和系统凭据存储与原项目分开。

上游已支持单机、Cluster、Sentinel、TLS、SSH 隧道、只读连接、Key 浏览与编辑、内存分析、Stream 和 BullMQ。RedisRust 在此基础上增加了中文多标签工作区，方便在多个 DB 间比较内存占用、在大 Key 中查找内容，以及定位尚未确认消息的消费者。

增强内容搜索的匹配规则来自本项目作者改造的 [Another Redis Desktop Manager](https://github.com/qishibo/AnotherRedisDesktopManager) 中的 `valueSearch.js`。项目先将规则移植到 [TypeScript](src/lib/search/valueMatcher.ts)，再将容器的批量匹配迁至 [Rust](src-tauri/src/search/mod.rs)。

## 新增与改进

| 功能 | RedisRust 的改进 |
| --- | --- |
| 多 DB 工作区 | 同时打开多个连接和 DB 标签，分别保留浏览位置和查询状态。连接卡片分行显示主机与端口，长地址悬停可查看，点击可复制。 |
| 连接管理 | Host 与端口分开填写，默认端口为 `6379`。可粘贴 Redis URI、IPv6 或多个节点，`rediss://` 会启用 TLS。 |
| 大库浏览 | Rust 维护已加载的键名与目录，前端只渲染可见区域附近的行。支持树形和平铺视图、类型筛选、按需加载和停止加载。 |
| 多 DB 内存分析 | 汇总各 DB 的 Key 数量与内存占用，区分抽样估算和全量扫描。可单独刷新某个 DB，也可分析全部非空 DB。支持前缀聚合、大 Key 排名和历史趋势。 |
| 单个 Key 明细 | 分别展示键名大小、逻辑大小、内存占用和 TTL。完整明细使用本地临时索引，支持排序、按类型和最小字节数筛选、分页、定位原 Key 和导出 CSV。 |
| 内容搜索 | 在 Hash、List、Set、ZSet、Stream 等容器内按文本、正则或 JSON 字段搜索。命中后即可查看详情，支持暂停、继续和按命中数自动暂停。 |
| Stream 消息 | 可按最近一段时间、今天、自定义本地时间或精确 ID 范围查询，支持正序与倒序浏览、查看正文、复制 ID 和查看前后文。 |
| Stream 消费者组 | 从详情顶部进入独立标签，查组名和消费者，查看待确认数量、未投递数量、投递进度估算及空闲时长。可按消费者和时长筛选待确认消息。 |

## 使用示例

### 哪个 DB、哪个 Key 占用最多内存？

1. 连接实例后按 `Ctrl+M` 打开「内存分析」。默认的「智能缓存」优先显示上次汇总，只对缺少汇总的 DB 抽样。反复打开页面不会自动全扫。
2. 标有 `≈` 的数字来自抽样。需要核对分布时，点击「重新分析全部」，或只刷新关心的 DB。生产环境可以选择「仅手动分析」和「生产保护」性能档。
3. 选择「完整明细」重新分析，按内存降序排列，或按类型和最小字节数筛选，再打开目标 Key。一个有 100 个字段的 Hash，逻辑大小是 100 个字段，内存占用则以字节计。

**为什么各 DB 内存之和与实例内存不同？** 各 DB 按 Key 的 `MEMORY USAGE` 累加，实例的 `used_memory` 还包含字典、客户端缓冲等开销。集合内部可能采用采样，扫描过程中也可能发生写入或过期。比较时应优先使用同一轮完整扫描的数据。

### 如何在大 Key 中找一条记录？

先用 `Ctrl+Shift+F` 查找 Key 名称。打开 DB 会先加载约 300 个 Key，底部可「加载更多」或「加载全部」。名称搜索默认按完整键名精确查找，空白输入不会提交搜索。也可选择包含、前缀或 Glob，例如 `order:*:events`。清空搜索条件即可返回普通浏览。打开 Key 后，使用详情里的内容搜索。

| 搜索模式 | 示例 | 用途 |
| --- | --- | --- |
| 文本 | `payment_failed` | 查找包含指定文本的字段或值 |
| 正则 | `/^order:\d+$/i` | 匹配形如 `order:123` 的记录 |
| JSON | `status=failed` | 在 JSON 中查找指定字段值，支持嵌套 JSON 字符串 |

Rust 分批读取并匹配容器内容，界面接收命中行和进度。重新搜索会重新读取 Redis，不持久化正文索引。结果缓冲达到上限时会暂停，可选择「释放结果并继续」。String 的本地查找范围为已加载的前 64 KiB。

### 如何排查 Stream 消费积压？

1. 打开 Stream，切换顶部的「消费者组」。输入组名即时筛选，按回车或点击「跨组查消费者」可查询各组的消费者。
2. **待确认（Pending）** 表示已投递、尚未确认的消息。**未投递（Lag）** 表示该组尚未收到的消息。投递进度达到 100% 时，仍可能有待确认消息。
3. 点击组或消费者的待确认数量，按消费者和空闲时长筛选，每页 50 条。可查看投递次数、消息正文和前后 1、5、30 分钟的消息。消息时间由条目 ID 换算，自定义 ID 可能与业务时间不同。
4. 自动刷新默认关闭，可选 5、10、30 或 60 秒。离开消费者组标签后停止。查询只读，不会确认、认领消息或重置消费进度。

按空闲时长筛选需要 Redis 6.2+。Lag 和已读条数需要 Redis 7.0+，服务器无法提供时显示 `—`。消息若已删除或被裁剪，待确认记录可能仍存在，但无法读取正文。

## 实测数据

以下是仓库已有的开发构建测试记录。两项测试的环境和工作量不同，不能直接比较耗时。

| 测试 | 两次耗时 | 测量范围 |
| --- | --- | --- |
| [本机浏览 100 万个短键](docs/浏览与明细分页实测.md) | 4.75 秒、5.46 秒 | 扫描键名、更新目录和读取根目录窗口，不含逐 Key 内存查询及界面绘制 |
| [公网分析约 25 万个 Key](docs/内存分析实测.md) | 9.66 秒、10.24 秒 | 单 DB 极速档，含内存查询、去重、前缀聚合和 Top 100 排序，不含完整明细索引 |

实际耗时受网络延迟、Key 长度、数据结构和服务端负载影响。极速档会增加 Redis 负载。

## 从源码运行

安装 [Node.js](https://nodejs.org/) 20+、[Rust](https://rustup.rs/) 稳定版及对应系统的 [Tauri 2 构建依赖](https://v2.tauri.app/start/prerequisites/)，然后运行以下命令。

```bash
git clone https://github.com/hebingking/RedisRust.git
cd RedisRust
npm ci
npm run tauri dev
```

### Windows x64 一键打包

双击根目录的 [build.cmd](build.cmd)，或在 PowerShell 运行 `.\build.cmd --no-pause`。脚本会在项目根目录的 `dist` 文件夹生成两个文件。文件名中的版本取自 `src-tauri/tauri.conf.json`。

升级版本时，只改 [tauri.conf.json](src-tauri/tauri.conf.json) 的 `version`，保持 `identifier` 不变。`build.cmd` 会先同步 `package.json`、`package-lock.json`、`src-tauri/Cargo.toml` 和 `src-tauri/Cargo.lock` 中的应用版本。状态栏和关于页面直接读取 Tauri 配置。如需只同步版本，在项目根目录运行 `node scripts/sync-version.mjs`。

| 输出文件 | 用途 |
| --- | --- |
| `RedisRust-<版本>-x64.exe` | 免安装版，双击运行，电脑需有 Microsoft Edge WebView2 运行时 |
| `RedisRust-<版本>-x64-setup.exe` | 简体中文或英文安装向导，安装到当前用户，缺少 WebView2 时联网补装 |

构建机需要 Node.js 20+、npm、Rust 稳定版 MSVC x64 工具链和 Visual Studio 的“使用 C++ 的桌面开发”工作负载（含 Windows SDK）。首次打包需要联网下载缺失的依赖及 NSIS 工具。若未安装 Rust MSVC 工具链，运行 `rustup toolchain install stable-x86_64-pc-windows-msvc`。

[build.ps1](build.ps1) 在首次缺少本地 Tauri CLI 时运行 `npm ci`，随后编译 Release 版，并用同一个 EXE 制作 NSIS 安装包。重新打包同一版本前请先关闭从 `dist` 启动的程序。同版本文件会被覆盖，旧版本和 Cargo 编译缓存会保留。输出文件默认没有代码签名。

### 开发检查

```bash
npm run check
npm run test:unit
cargo test --manifest-path src-tauri/Cargo.toml
```

涉及真实 Redis 的集成测试会写入或清空测试数据。请使用[隔离测试脚本](scripts/test-isolated.ps1)创建临时实例，避免将 `REDIS_TEST_URL` 或 `REDISRUST_TEST_URL` 指向已有业务实例。

## 许可与致谢

本项目采用 [MIT 许可证](LICENSE)，保留上游版权声明。

- [Redis Manager](https://github.com/minhduc2001/redis-manager) · Copyright © 2026 Ngô Minh Đức · MIT
- [Another Redis Desktop Manager](https://github.com/qishibo/AnotherRedisDesktopManager) · Copyright © shibo · MIT
