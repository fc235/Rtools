# rtools

用 Rust 编写的跨平台（Windows / macOS）快速启动器。可选择只显示搜索框的简洁模式，或显示固定应用和最近使用记录的完整模式。

## macOS 支持

macOS 版仅支持搭载 Apple Silicon（M 系列芯片）的 Mac。`Rtools.app` 以 arm64 原生运行。

- **应用索引与拼音搜索**：自动索引 `/Applications`、`/System/Applications`、`~/Applications`、Finder 及 Spotlight 发现的 `.app` 应用，支持中文显示名（如「日历」「系统设置」）与英文名双重匹配及拼音首字母搜索。
- **Spotlight 文件搜索**：输入 `find` 回车即可通过系统内置 Spotlight (`mdfind`) 搜索本地文件、文件夹和应用，支持分类筛选与名称/大小/时间排序。
- **菜单栏与浮窗**：以无 Dock 图标的 Accessory 模式运行，带原生顶部菜单栏图标（左键打开，右键菜单），支持跨桌面空间和全屏应用上方浮窗显示、启动时读取系统浅色或深色主题。
- **快捷键**：默认唤起快捷键为 `Option+Space`（可在设置中修改，支持 `Cmd` / `Option` / `Ctrl`）；应用内支持 `Cmd+,` 打开设置、`Cmd+1` 至 `Cmd+9` 快速选择、`Cmd+Enter` 在访达中显示。
- **开机启动与插件**：支持通过 `~/Library/LaunchAgents/com.rtools.launcher.plist` 配置开机后台启动；内置 Python/Shell/原生可执行文件插件支持（示例插件使用 `/usr/bin/python3`）。
- **划词取词权限**：首次使用键盘划词翻译或鼠标中键长按取词时，请在「系统设置 → 隐私与安全性 → 辅助功能」中允许 Rtools。macOS 只通过辅助功能读取选区，不会自动模拟复制或改写剪贴板。没有选中文字或应用不支持读取选区时，可手动粘贴，或在中键面板点「用剪贴板」核对文字后执行。

### macOS 构建与打包

在 M 系列 Mac 上使用支持 Rust 2024 edition 的原生工具链（`aarch64-apple-darwin`）构建。

```bash
# 运行测试
cargo test

# 构建单文件、应用和安装包
./installer/build_macos.sh

# 启动应用
open target/dist/Rtools.app
```

构建结果在 `target/dist/`。GitHub Actions 在推送后将以下文件和 `SHA256SUMS` 保存到 `Rtools-macOS-arm64` 构建产物中。

| 文件 | 用法 |
| --- | --- |
| `Rtools-版本号-macOS-arm64-standalone.zip` | 在 Mac 上解压得到单个可执行文件 `rtools`，在终端用 `./rtools` 启动。 |
| `Rtools-版本号-macOS-arm64.zip` | 解压得到 `Rtools.app`，可直接双击试用。 |
| `Rtools-版本号-macOS-arm64.pkg` | 双击安装到 `/Applications/Rtools.app`。 |

试用版程序使用临时签名，安装包未签名。两者均未经过 Apple 公证，macOS 可能阻止首次启动或安装。

## 下载

在 [GitHub Releases](https://github.com/fc235/Rtools/releases/latest) 下载 Windows x64 版，任选一种即可。

| 文件 | 使用方式 |
| --- | --- |
| `rtools.exe` | 单文件版，放到常用目录后双击运行。 |
| `rtools-版本号-x64-setup.exe` | 安装版，默认安装到 `%LOCALAPPDATA%\Programs\rtools`，创建开始菜单入口，可选桌面快捷方式。可在 Windows「已安装的应用」中卸载。 |

两个版本共用 `%APPDATA%\rtools` 下的设置、历史记录和插件，卸载时保留。切换版本或移动程序前，先关闭旧版的开机启动并保存，输入 `quit` 回车退出，再从新位置启动并按需重新开启。两个版本都不捆绑 Everything。

## 首页模式

按 `Ctrl+,` 打开「设置」，在「首页显示模式」中选择模式，点击「保存并生效」。

- **简洁模式**默认只显示搜索框，输入后列出搜索结果。
- **完整模式**每行显示 8 个应用，固定应用在上方，最近使用默认显示 16 个，点击「展开」可查看更多。单击图标启动，右键可固定、取消固定或移除最近记录。输入文字后显示搜索结果，清空后恢复完整首页。
- 最近使用按通过 rtools 成功启动应用的先后顺序排列，最新的在前，最多保留 64 条。固定应用不会重复显示在最近使用中。旧版只记录启动次数，升级后需从 rtools 启动应用才会出现最近记录。

## 使用

按住鼠标左键拖动搜索栏左侧图标、文字右侧的空白处、页面标题栏或底部提示栏，即可移动面板。下次唤起时，面板仍会在鼠标所在屏幕居中偏上显示。

| 操作 | 效果 |
| --- | --- |
| 直接输入应用名、拼音或首字母，例如 `wyy`、`任务.bat`、`rw.bat` | 按空格或回车打开选中的应用。可带后缀区分同名的 `.exe`、`.bat`、`.cmd` 和 `.lnk`。 |
| 从桌面或资源管理器把应用拖到首页 | 加入本地应用列表，立即可搜索。支持一次拖入多个程序、快捷方式或文件夹。 |
| 粘贴程序完整路径，例如 `"D:\我的工具\启动 服务.cmd"` | 无需等待索引，按回车直接打开；Ctrl+Enter 定位到文件。 |
| 输入 `设置` 或 `settings` 并回车 | 修改全局快捷键、中键长按时长、本地应用目录、开机启动，或进入插件管理。也可以按 Ctrl+, 或点击输入框右侧的热键标签。 |
| 输入 `检查更新` 或 `checkupdate` 并回车 | 在设置页查看当前版本并检查 GitHub 上的最新正式版。 |
| 输入 `插件` 或 `plugins` 并回车 | 管理本地插件。输入 `/` 查看已启用的命令，例如 `/upper hello`。 |
| 输入 `find`，按回车 | 进入文件搜索，可选分类或输入文件名、路径、Everything 查询表达式。点排序字段切换顺序，回车打开。打开结果后窗口会保留当前搜索 30 秒，期间再次唤起可继续查看，Esc 返回首页。 |
| 输入 `12+8` | 实时显示 `20`。回车将 `20` 放回输入框，光标留在末尾；追加 `*5` 并回车得到 `100`。不复制、不隐藏窗口。 |
| 选中内容后长按鼠标中键（默认 500 毫秒） | 原文进入备选区。默认回车翻译，Alt+2 搜索本地文件，也可筛选并执行已启用的插件命令。 |
| 选中文字后按翻译快捷键 | 直接打开中英翻译。也可在应用搜索中输入 `fy hello` 并回车。翻译页按回车复制译文，Backspace 编辑原文。 |

计算支持括号、正负号以及 `+ - * / × ÷ % ^`（`%` 为取余，`^` 为乘方）。使用浮点数计算，结果可能有舍入误差。

## 中键操作面板

选中一段文字后按住滚轮。面板打开时，原文会放进「备选区」，光标停在上方的筛选框。打开面板和筛选操作都不会发送原文或运行插件。

- **筛选操作**　输入「翻译」、`find`、插件名称或命令关键词（如 `upper`）。按 ↑ / ↓ 选择，回车执行，或直接点击。筛选词不会替换原文，选中的 `quit`、`/upper` 等也只作为文字处理。
- **编辑原文**　点击预览或「编辑」可展开全文。Shift+Enter 换行，Enter 完成编辑并返回筛选框。点击「清空」可重新输入或粘贴。没有读到选区时会自动进入编辑状态。
- **用剪贴板**　点击「用剪贴板」可把当前剪贴板文字放进备选区。替换或编辑原文时，筛选词和高亮的操作都会保留。核对后按回车执行。读取失败、纯空白或超过 16,384 个字符时保留原文。没有选区时不会自动取用剪贴板里的旧内容。
- **执行操作**　未筛选时第一项是中英翻译，第二项是搜索本地文件，其后是已启用的插件。文件搜索会把多行内容合并为一行，插件接收保留换行和空格的原文。网页搜索可由插件提供。
- **返回面板**　从面板进入文件搜索后按 Esc 返回，在翻译页按 Backspace 返回。插件结果页按 Esc 返回时，刚才运行的命令仍会高亮。备选区和筛选词都会保留。在筛选框按 Esc 清除筛选，再按 Esc 返回首页。

## 设置

- **检查更新**　点击设置页顶部的「检查更新」，或在托盘右键菜单中选择同名选项。仅在手动检查时向 GitHub 查询正式版，不发送搜索内容、选区、剪贴板或设置。发现新版后，点击「前往下载」在浏览器打开发布页。检查失败时可重试或点击「查看发布页」。程序不会自动下载或安装。
- 「显示系统托盘图标」默认开启。左键单击 Windows 右下角的 rtools 图标可唤起面板，右键可打开设置、检查更新或退出。图标可能在任务栏的「显示隐藏的图标」里。关闭开关并点击「保存并生效」只会隐藏图标，仍可用快捷键唤起面板，输入 `quit` 退出。
- 「开机启动」默认关闭。打开开关并点击「保存并生效」后，当前用户下次登录 Windows 时，rtools 会在后台运行。按唤起快捷键或再次打开程序即可显示面板。关闭开关并保存可移除启动项。移动程序前请先关闭此选项，在新位置重新开启。
- 在「全局快捷键」中点击按键框后，按下新组合，例如 Ctrl+Shift+U。支持 Ctrl 或 Alt 搭配其他键，也可以单独使用功能键。Esc 取消录制，再按一次返回首页。
- 「长按鼠标中键打开面板」和「键盘划词翻译」可以独立开关。中键长按时长可调至 250–1500 毫秒。在当前窗口内按住滚轮，达到时长只触发一次。明显拖动或切换窗口会取消本次操作。短按仍由原应用处理。
- 在 Windows 上，长按中键和翻译快捷键共用同一套取词逻辑。先读取焦点控件或上层文档的系统选区。若标准编辑框确认有选区，会尝试发送原生复制消息（`WM_COPY`）。控件不支持选区接口或编辑器仍无法返回已选文字时，会尝试 Ctrl+C。复制前备份剪贴板，读取后尝试恢复。密码框不取词，识别到终端、明确空选区或无法备份剪贴板时不模拟复制。
- **Windows 拖选恢复**　任一取词入口启用时，rtools 会在鼠标左键拖选结束后尝试读取选区，读不到时尝试用拖选起止位置估算文字范围。只在内存中暂存最近一次结果，最多 3 秒。重新点击左键、右键、切换窗口或焦点控件时清除。关闭两个入口可停用此功能。
- 实时取词成功时，中键打开备选区，翻译快捷键直接在线翻译。在 Windows 上，如果只能恢复刚才的拖选内容，两个入口都会先显示备选区，请核对后按回车翻译。恢复失败时还会尝试读取列表选中项的名称，多项用换行分隔。没有系统文本接口且无法复制的区域可能仍然读不到文字。无需 OCR。
- 「本地应用」列出手动添加的应用和文件夹。可从资源管理器将 `.exe`、`.bat`、`.cmd`、`.lnk` 快捷方式或文件夹拖到设置面板。拖入或移除后点击「保存并生效」，点击「取消」会放弃这些修改。
- 从外部拖动文件时，首页或设置面板会保持可见。拖入单个应用只记录其路径，拖入文件夹会扫描其子目录。拖入不会运行或移动应用，移除不会删除磁盘文件。已由开始菜单等来源收录的应用，移除手动记录后仍可能出现在结果中。
- 点击「保存并生效」即可应用，不必重启。开机启动使用当前用户的 Windows 启动项，其他设置和应用启动次数保存在 `%APPDATA%\rtools\state.json`。注册失败或写入失败会保留原有按键。恢复默认按键会保留开机启动设置、目录和启动记录。

## 插件

1. 输入 `插件` 回车，或打开「设置 → 插件管理」。点击「添加示例」，再启用「文本工具」。
2. 选中 `Hello 世界` 后长按中键，选「转为大写」得到 `HELLO 世界`。也可以在首页输入 `/upper Hello 世界` 直接运行，或使用 `/lower` 和 `/length`。
3. 处理剪贴板时，复制文字，在首页输入 `/upper`。提示「预览剪贴板」时，第一次回车把文字放入备选区，确认后再按回车运行。也可在中键面板点「用剪贴板」。Ctrl+Enter 复制插件结果，回车可将单行短结果放回输入框。
4. 添加新插件：点击「打开插件目录」，把含 `plugin.json` 及入口文件的**整个文件夹**放进 `%APPDATA%\rtools\plugins`，回到插件管理点「重新加载」，确认来源后启用。不需要重编译或重启 rtools。停用保留文件；卸载时先停用，再移走该文件夹并重新加载。

输入 `/` 列出命令。只输入前缀时回车补全，例如 `/up` → `/upper `，不会运行。运行中按 Esc 取消，查看结果时按 Esc 返回，修改输入或隐藏窗口也会取消任务。

从 v0.4.0 开始，插件命令可选择开启剪贴板预览。已安装的旧示例不会自动更新，仍可从中键面板使用剪贴板。要让首页的 `/upper` 支持预览，可备份旧目录，用新版 [text-tools](examples/plugins/text-tools) 替换后重新加载并启用。

新插件默认停用，开关立即保存，和普通设置的草稿分开。插件以当前用户权限运行，**不是沙箱**。请只启用可信代码。普通应用搜索、文件搜索和计算不调用插件。

开发新插件可从 [独立模板仓库及开发指南](https://github.com/fc235/rtools-plugin-template) 开始，也可参考 [插件协议](docs/plugins.md) 和 [文本工具示例](examples/plugins/text-tools)。支持 Windows PowerShell 脚本和独立 EXE，使用标准输入输出交换 UTF-8 JSON。

## 本地应用和文件搜索

- 启动时分批索引开始菜单、桌面、Microsoft Store、自选目录、常用安装位置和 PATH 中的程序。索引时不运行扫描到的可执行文件或脚本。新增程序后可输入 `reindex` 回车刷新。
- 本机已运行 Everything 时，后台还会用固定的扩展名条件补充其他位置的可执行程序，过滤部分系统、缓存、安装和卸载文件。普通输入不会作为 Everything 查询发送。没有 Everything 也能搜索常规位置、自选目录、打开完整路径和计算。
- 完整路径只接受实际存在的本地盘符路径，支持空格、中文和外层双引号，不把输入解析为命令行，不接受额外参数。直接启动程序或脚本时，使用文件所在目录作为工作目录。请核对列表中的文件名和路径，只运行可信程序。
- 输入 `find` 并回车后先显示文件搜索框和分类栏。输入关键词或选择「全部」以外的分类才开始查询。未检测到 Everything 时，点击「官网下载 Everything」可打开 [voidtools 中文下载页](https://www.voidtools.com/zh-cn/downloads/)。建议选择 Everything 1.4 x64 标准版，精简版不支持文件搜索所需的 IPC 接口。已安装的用户直接启动 Everything，回到 rtools 按回车重试即可。rtools 不会自动安装软件或扫描全盘。
- 分类栏包括「全部、EXE、文档、图片、视频、音频、压缩包、脚本、文件夹」。输入前可以点分类直接浏览，输入后切换分类会保留关键词。文档包括 Office、PDF、TXT 等；BAT 和 CMD 在「脚本」中。其他格式可在「全部」下输入 Everything 表达式，例如 `ext:rs;toml`。
- 默认按相关性排列。点击「名称」先按升序排列；「大小」先看最大的，「创建时间」「修改时间」先看最新的。再次点击同一字段反转顺序；点击「相关」恢复默认。排序先在 Everything 中完成，再取前 16 项。结果显示大小和本地时间，默认显示修改时间，按创建时间排序时显示创建时间。文件夹大小取决于 Everything 是否已索引该字段，未知大小不会当作 0 B。

**翻译**会把原文发送到在线翻译服务（Bing、MyMemory，英文单词还会查询有道词典）。Windows 划词优先读取 UI Automation 选区；部分编辑器需要通过 Ctrl+C 获取文字。此时会先备份剪贴板（包括纯文本、常见图片、文件列表、HTML 和 RTF 等），核对来源及变化后尝试恢复。不能安全备份时会放弃模拟复制。请勿翻译敏感信息。

## 快捷键与命令

- 唤起或隐藏：自动选择时依次尝试 `Alt+Space`、`Ctrl+Space`、`Alt+R`，以输入框右侧显示的热键为准。设置面板的自定义按键优先于环境变量 `RTOOLS_HOTKEY` 和默认组合。
- 划词翻译：依次尝试 `Ctrl+Alt+T`、`Alt+Q`、`Ctrl+Alt+F`。输入 `fy `（末尾有空格）可查看当前绑定。自定义变量为 `RTOOLS_TRANSLATE_HOTKEY`。
- ↑ / ↓ 或 Tab 选择，回车执行；Alt+1 至 Alt+9 直接执行对应结果。Ctrl+Enter 打开文件或快捷方式所在位置。首页输入应用名且光标在末尾时，也可按空格打开；要在名称中输入空格，可用 Shift+空格或直接粘贴。文件搜索、计算、翻译、插件参数和完整路径仍可正常输入空格。
- 点击其他窗口后浮窗自动隐藏，**30 秒内**用唤起快捷键或重新运行程序，可恢复之前的页面、输入、分类、排序、选中项和设置草稿。只在内存中短暂保留，不写入配置。正在运行的插件会取消，不会自动重跑。
- 在应用搜索中，Esc 清空输入，输入框为空时按 Esc 隐藏。主动隐藏、打开应用或文件、超过 30 秒再唤起，都会回到所选模式的首页。
- `reindex` 重建应用索引，`quit` 退出程序。显式输入 `bd 关键词` 或 `gg 关键词` 后按回车，可在浏览器中搜索。

## 构建与测试

在 Windows 上使用支持 Rust 2024 edition 的工具链，在项目目录执行：

```powershell
cargo build --release --locked
.\target\release\rtools.exe
```

发布版不显示控制台窗口。需要查看调试输出时，先退出已有实例，再执行 `cargo run --locked`。

同时生成单文件和安装包时，使用 Windows x64 MSVC 或 GNU LLVM 工具链，安装 Inno Setup 6.3 或更高的 6.x 版本，然后运行以下脚本。脚本读取 Cargo 版本号，将两个文件写入 `target\dist` 并输出 SHA-256。可用 `-Compiler` 指定 ISCC.exe 的路径。

```powershell
.\installer\build.ps1
```

```powershell
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

常规测试不需要运行 Everything 或访问翻译服务。可按需执行集成测试：

```powershell
cargo test --locked live_everything -- --ignored
cargo test --locked live_executable_index -- --ignored
cargo test --locked live_launch_local_fixtures -- --ignored
cargo test --locked live_plain_space -- --ignored
cargo test --locked live_hotkey_rebind -- --ignored
cargo test --locked live_tray -- --ignored
cargo test --locked live_update_check -- --ignored --nocapture
cargo test --locked live_save_settings -- --ignored
cargo test --locked live_middle -- --ignored --test-threads=1
cargo test --locked live_native_copy -- --ignored
cargo test --locked live_chromium_message -- --ignored
cargo test --locked live_plugin_search -- --ignored
cargo test --locked live_plugin_clipboard_preview -- --ignored
cargo test --locked live_plugin_windows_clipboard -- --ignored --test-threads=1
cargo test --locked plugins::tests -- --ignored
cargo test --locked live_translate -- --ignored
```

启动集成测试仅运行临时创建的无害程序和脚本。快捷键测试短暂注册高位功能键组合，设置保存测试使用隔离的临时配置。中键和原生复制集成测试会短暂聚焦原生测试控件，使用并恢复剪贴板，对照中键和翻译快捷键读取的文字，并在临时目录中运行示例插件。Chromium 选区测试需要安装 Chrome，会使用临时配置打开拦截复制的本地测试页，验证选区读取、选区消失后的一次性恢复和按坐标取词。

`live_update_check` 会从首页命令、设置按钮和托盘命令分别请求 GitHub 公开发布信息，检查界面显示的版本状态。测试不打开浏览器，也不下载安装包。

### 验证插件剪贴板预览

`live_plugin_windows_clipboard` 在子进程中使用非交互窗口站和临时配置。它用 Windows 编辑框复制两行文字，通过主程序的搜索框和操作面板运行内置 `/upper`，还会检查原生选区、手动替换、空剪贴板和 Esc 返回。无法隔离或该窗口站的剪贴板已被占用时，测试会失败，不会改用桌面剪贴板。

要测试独立模板的 `/oneline`，将下面的路径改为已检查过的模板目录。测试会复制清单和脚本，在当前用户权限下运行 `main.ps1`。

```powershell
$previous = $env:RTOOLS_TEST_TEMPLATE
try {
    $env:RTOOLS_TEST_TEMPLATE = (Resolve-Path -LiteralPath '..\rtools-plugin-template' -ErrorAction Stop).Path
    cargo test --locked live_plugin_windows_clipboard -- --ignored --test-threads=1
} finally {
    $env:RTOOLS_TEST_TEMPLATE = $previous
}
```

测试通过窗口句柄读取选区，再交给中键面板。要复核长按手势和焦点切换，请在独立的交互式 Windows 会话中启动新版程序，启用模板，在编辑器里选中两行文字并长按中键。确认面板只显示选中部分，选择「合并为一行」后再按 Esc 检查原文和高亮项。
