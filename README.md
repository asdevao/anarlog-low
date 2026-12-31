# anarlog-low

anarlog-low 是开源项目 [fastrepl/anarlog](https://github.com/fastrepl/anarlog)（MIT 许可）的 Windows 本机修改版：不登录账号、不连接官方服务器，录音、转写、听写和 AI 摘要都在自己的电脑上完成，AI 功能使用自己的密钥。

English: an unofficial, account-free Windows build of [anarlog](https://github.com/fastrepl/anarlog). Everything runs locally; transcription uses whisper.cpp or your own speech-to-text service, AI features use your own OpenAI-compatible API key. See the tables below (Chinese).

> 本项目是非官方修改版，与 Fastrepl, Inc.（Anarlog 团队）没有关系。“Anarlog”名称和图标归其所有者所有，本项目只是沿用。上游的原文 README 保存在 [docs/upstream-README.md](docs/upstream-README.md)。

![界面演示](assets/readme/anarlog-2.0-demo.gif)

*动图来自上游项目，界面与本修改版相同。*

## 1. 和上游相比改了什么

| 方面 | 上游 anarlog | 本修改版 |
| --- | --- | --- |
| 账号 | 需要登录，部分功能要 Pro 订阅 | 不需要账号；依赖 Pro 账号的本机功能直接可用 |
| 云同步、分享、更新检查 | 连接 anarlog.so | 代码保留但默认关闭，不发起连接 |
| 默认转写 | 官方转写服务 | 本地 whisper.cpp（在设置里下载模型） |
| 默认 AI 提供方 | 官方服务 | 无默认；可填任意 OpenAI 兼容服务，或使用 Agnes |
| Agnes | 不支持 | 新增提供方 Agnes，密钥取自环境变量 `AGNES_API_KEY` |
| 听写 | 按住说话，文字逐键模拟输入 | 新增免提模式（按一下开始、再按一下结束），文字经剪贴板粘贴到当前输入框；不支持整段转写的服务也能用于听写 |
| 全局快捷键 | `RegisterHotKey` | 改用低级键盘钩子触发，解决部分 Windows 机器上快捷键没有反应的问题；附加的取消键被其他程序占用时自动退回单独的 Escape |
| 企业版目录 | `enterprise/`（商业许可） | 已移除 |

代码基于上游提交 `4fdd3b4`。修改集中在 `apps/desktop/src` 和 `crates/owhisper-client`，具体改动按主题拆成独立提交，提交说明里写了原因。

## 2. 功能

- **录音**：麦克风和系统声音同时录制，录音保存在本机数据库，支持全文搜索。
- **实时转写**：录音时显示文字；默认用本地 whisper.cpp 模型，也可以在设置里换成任何 Deepgram 兼容或 OpenAI 兼容的自定义转写服务。
- **AI 摘要**：录音结束后生成总结、待办事项和标题；在“问问题”面板里就录音内容对话（会调用列表、搜索等工具）。提供方可以是任意 OpenAI 兼容的对话模型，或 Agnes。
- **听写**：在任意程序的输入框里用语音输入文字。
- **界面语言**：英文、简体中文。

## 3. 安装

### 3.1 下载可执行文件

到 [Releases](https://github.com/asdevao/anarlog-low/releases) 下载 `desktop-gpui-x.y.z.exe`。

- 适用于 Windows 10 / 11（x64），单个文件，不需要安装。
- 文件没有数字签名，第一次运行时 Windows 会提示“已保护你的电脑”，点“更多信息”→“仍要运行”。
- Release 里的可执行文件由一个私有分支构建：除了本仓库源码包含的功能，它还内置了两个第三方服务的接入（实时转写、录音总结）并设为默认提供方。这两部分的源码不在本仓库里，也不保证一直可用；不想用它们时，在设置里把转写和 AI 提供方换成自己的服务即可。

### 3.2 从源码构建

需要：

- Rust 工具链（版本由 `apps/desktop/rust-toolchain.toml` 指定，`rustup` 会自动安装）
- Visual Studio Build Tools（“使用 C++ 的桌面开发”工作负载和 Windows SDK）
- CMake
- LLVM（提供 libclang）

```powershell
git clone https://github.com/asdevao/anarlog-low.git
cd anarlog-low\apps\desktop
cargo build --locked --release -p desktop-gpui
# 产物：target\release\desktop-gpui.exe
```

6 核机器上完整编译大约 15 分钟，产物约 260 MB。从源码构建的版本默认使用本地 whisper，默认没有 AI 提供方。

## 4. 使用

1. **下载转写模型**：设置 → 语音 → 默认模型，选一个 whisper 模型下载。Tiny 体积小、速度快，可以先试；Large-v3 Turbo 更准确。
2. **录音**：默认快捷键 `Ctrl+Alt+R` 开始和停止，也可以点主界面的录音按钮。录音结束后自动转写，并在左侧列表里按时间排列。
3. **听写**：设置 → 听写，打开听写开关和免提模式。默认快捷键 `Ctrl+M`：先点进要输入的文字框，按一下开始说话，再按一下结束，文字会粘贴进去；免提模式关闭时按住说话。按 `Esc` 取消本次听写。快捷键都可以在设置里改。
4. **AI 摘要**：设置 → AI，选择提供方并填入自己的密钥。使用 Agnes 时见下一节。填好以后，录音结束后会生成总结，“问问题”面板可以对话。

## 5. 配置

| 项目 | 说明 |
| --- | --- |
| `AGNES_API_KEY` | 环境变量。设置里 Agnes 没有保存密钥时，程序读取它。Agnes 的服务地址在中国大陆需要通过代理访问，使用前请设置系统代理 |
| 数据目录 | `%USERPROFILE%\.anarlog-gpui-sandbox`（数据库 `library.sqlite`、录音文件 `vault\`、搜索索引）。卸载时删除这个目录即可 |
| `--profile <目录>` | 命令行参数，指定另一个数据目录，用来隔离测试数据 |

## 6. 已知限制

- 只在一台 Windows 11 电脑上测试过，macOS 和 Linux 没有验证。
- 可执行文件没有数字签名，也没有在全新的 Windows 系统上验证过。
- 日志里偶尔出现、尚未修复的问题：停止录音时 `capture_finish_failed`；搜索索引写入报“拒绝访问 (os error 5)”；窗口句柄无效的错误提示。这些不影响录音和转写结果。
- 麦克风使用情况（哪些程序正在使用麦克风）在 Windows 上读取失败，属于显示信息，不影响录音。
- Release 里的两个第三方服务接入没有公开源码，也没有服务方的授权说明，可能随时失效。

## 7. 开发

```powershell
cd apps\desktop
cargo check --locked -p desktop-gpui --all-targets
cargo clippy --locked -p desktop-gpui --all-targets -- -D warnings
cargo test --locked -p desktop-gpui
cargo fmt --check
```

推送和拉取请求时 GitHub Actions 会运行代码格式检查、前端检查、工作流安全扫描，以及 Windows 和 Linux 上的桌面程序编译检查（`.github/workflows/desktop.yaml`）。

## 8. 许可证

MIT，版权声明属于上游作者 Fastrepl, Inc.，见 [LICENSE](LICENSE)。上游 `enterprise/` 目录及其商业许可（`LICENSE.enterprise`）不包含在本仓库中。
