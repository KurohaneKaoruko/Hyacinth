# Hyacinth · 风信子输入法

面向 Windows x64 的轻量中文输入法。Rust 解码引擎、TSF 文本服务和候选窗随宿主应用加载，使用本地内存映射词典，无需后台服务或开机自启。

## 构建和安装

准备 Rust stable（已用 Windows GNU 工具链验证）、对应的链接器和 PowerShell。在仓库根目录运行以下命令。

~~~powershell
./platforms/windows/build-installer.ps1
~~~

脚本从源码编译词典、DLL 和安装器。双击 `dist/Hyacinth-Setup.exe`，确认管理员权限后，用 **Win + 空格** 切换至 Hyacinth。安装目录为 `%ProgramFiles%\Hyacinth\<版本>`。通过 Windows「已安装的应用」卸载，或执行 `./dist/Hyacinth-Setup.exe --uninstall`。卸载时仍在使用的文件可能需要在关闭宿主应用后清理。

## 输入

| 操作 | 按键 |
| --- | --- |
| 选择当前页首选或指定候选 | 空格或数字 1–9 |
| 上一页、下一页 | `-`、`=` |
| 上屏原文、取消组字 | 回车、Esc |
| 中英文切换 | 单击 Shift |
| 循环切换全拼、双拼、五笔 86 | Ctrl + 反引号 |

## 设置与修复

在开始菜单搜索 **Hyacinth 设置**，或运行 `./dist/Hyacinth-Setup.exe --settings`。选择「候选排列 → 横向排列」后保存，下一轮输入生效。默认竖排，横排空间不足时自动换行。设置页还可以选择全拼、双拼或五笔，调整双拼方案、每页候选数（1–9）、字号（14–24），以及是否用 Shift 切换中英文。

升级后请重新打开仍在使用旧版的应用。若 Win + 空格 列表中没有 Hyacinth，点击设置页的「修复输入法」，或运行 `./dist/Hyacinth-Setup.exe --repair`，再切换到 Hyacinth 并输入 `nihao`，按空格确认。安装与运行错误分别记录在 `%TEMP%\hyacinth-setup.log` 和 `%TEMP%\hyacinth-debug.log`。

配置文件位于 `%APPDATA%\Hyacinth\config.toml`。旧配置缺少的字段使用默认值。

~~~toml
mode = "quanpin"  # quanpin / shuangpin / wubi
scheme = "flypy"  # flypy / ziranma / mspy
page_size = 9
layout = "vertical" # vertical / horizontal
font_size = 17
shift_toggle = true
~~~

## 开发

- `crates/ime-core` 负责切分、码表、双拼和 Viterbi 整句解码。
- `platforms/windows` 负责 TSF 注册、按键、异步组字和候选窗。安装器在 `tools/setup`，与 DLL 共用注册标识。
- `tools/dict` 编译 [原始词典](assets/dicts/SOURCES.md)。开发时可用 `HYACINTH_DICT` 指定词典文件，或用 `HYACINTH_CONFIG_DIR` 指定配置目录。

~~~powershell
cargo fmt --all --check
cargo test --locked --workspace
cargo bench -p ime-core --bench decode
~~~

请先运行打包脚本生成真实词典，否则依赖该词典的集成测试会跳过。安装器的 `bundle` 特性由脚本启用，将构建完成的 DLL 和词典嵌入单个 EXE。

候选窗在宿主进程内绘制，部分全屏应用的兼容性仍需验证。双拼词组使用推断读音，多音字可能出现误码。
