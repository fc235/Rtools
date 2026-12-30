# rtools 本地插件开发指南 · API 1

一个插件就是一个文件夹，包含命令清单和程序。rtools 负责查找命令、展示结果、复制和回填；插件自己实现功能。增加命令或新增一个插件不需要改动 Rust 主程序。

## 先运行例子

输入 `插件` 回车 → 「添加示例」→ 启用「文本工具」→ Esc。也可以从项目里的 [示例目录](../examples/plugins/text-tools) 复制整个 `text-tools` 文件夹。添加示例不会覆盖已有同名目录。

用同一条「转为大写」命令处理 `Hello 世界`，三种入口都应得到 `HELLO 世界`。

| 入口 | 操作 | 插件收到的 `input` |
| --- | --- | --- |
| 选中文字 | 长按中键，筛选 `upper`，回车 | 备选区当前原文，包含用户的编辑 |
| 剪贴板 | 首页输入 `/upper` 回车预览，核对后再回车。也可在中键面板点「用剪贴板」再选命令 | 用户确认的备选区原文。执行时不会重新读取剪贴板 |
| 手动参数 | 首页输入 `/upper Hello 世界` 回车 | 第一个分隔符后的 `Hello 世界` |

每次只传一份文字。插件直接处理 `input`，不要自行模拟复制或调用 `Get-Clipboard` 兜底。插件命令的剪贴板预览只接受非空白的 Unicode 文字，最多 16,384 个字符，读取失败时保留备选区原文。备选区显示图片、文件或文件夹时只提供本地复制操作，API 1 插件不会收到图片或文件列表。

```text
%APPDATA%\rtools\plugins\
  text-tools\
    plugin.json
    main.ps1
  my-plugin\
    plugin.json
    my-tool.exe
```

只扫描插件目录的**直接子目录**，不解压安装包，不执行安装脚本。可以在「设置 → 插件管理」打开目录。文件变动后点击「重新加载」；每次启动也会重新扫描。目录、清单或入口内容变化后，该版本需要重新启用。启用状态保存在 `%APPDATA%\rtools\state.json`。

## 新增自己的命令

以新建一个空格转连字符的 `/slug` 命令为例，把下面两个文件放到 `%APPDATA%\rtools\plugins\slug-tool\`。清单保存为 UTF-8；Windows PowerShell 5.1 脚本如含中文，建议保存为 **UTF-8 带 BOM**。

**plugin.json**

```json
{
  "api_version": 1,
  "id": "slug-tool",
  "name": "短名称生成器",
  "version": "1.0.0",
  "description": "将空格变成连字符，例如 /slug Hello World",
  "entry": "main.ps1",
  "commands": [
    { "keyword": "slug", "title": "生成小写短名称", "on_empty": "preview_clipboard" }
  ]
}
```

**main.ps1**

```powershell
$ErrorActionPreference = 'Stop'
$utf8 = [Text.UTF8Encoding]::new($false)
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), $utf8)
$request = $reader.ReadToEnd() | ConvertFrom-Json
$text = ([string]$request.input).Trim().ToLowerInvariant()
if ($text.Length -eq 0) {
    $reply = @{ error = 'Usage: /slug Hello World' }
} else {
    $reply = @{ text = ($text -replace '\s+', '-') }
}
$writer = [IO.StreamWriter]::new([Console]::OpenStandardOutput(), $utf8)
$writer.WriteLine(($reply | ConvertTo-Json -Compress))
$writer.Flush()
```

重新加载并启用「短名称生成器」。输入 `/slug Hello  World` 回车，结果应为 `hello-world`。想让同一个插件处理多条命令，在 `commands` 里添加条目，再按 `$request.command` 分派即可。参见 [完整清单](../examples/plugins/text-tools/plugin.json) 和 [脚本](../examples/plugins/text-tools/main.ps1)。

## 清单约定

| 字段 | 约定 |
| --- | --- |
| `api_version` | 整数 `1`。未知版本不加载。 |
| `id` | 唯一标识，1–64 个 ASCII 小写字母、数字、`-`、`_` 或 `.`。目录名不必与它一致。两个插件使用相同 ID 时都不加载。 |
| `name`、`version` | 非空字符串，最长分别为 64、32 个字符。版本是展示信息，不代表信任。 |
| `description` | 可选说明，最长 256 个字符。建议写一条可直接使用的命令。 |
| `entry` | 同一文件夹内的普通 `.ps1` 或 `.exe` 文件名，最长 128 个字符，以字母、汉字或数字开头，还可含空格、`.`、`-`、`_`。不能写路径、参数、链接或 Windows 设备名。 |
| `commands` | 1–64 个命令对象，每条都需要 `keyword` 和 `title`。 |
| `keyword` | 不带 `/`，1–32 个字符，首字符为字母或汉字，后面可含字母、汉字、数字、`-`、`_`。ASCII 字母不区分大小写，会以小写发送给插件。 |
| `title` | 搜索结果中的名称，非空，最长 80 个字符。 |
| `on_empty` | 命令级可选字段。省略或 `"run"` 表示无参数时仍传空字符串运行。`"preview_clipboard"` 表示完整命令无参数时，用户选择后先预览剪贴板，确认后才运行。其他值会导致清单加载失败。 |

rtools 从 v0.4.0 开始支持 `on_empty`，API 1 的请求和响应保持不变。v0.3.0 及更早版本会忽略该字段，因此入口仍应处理空输入。修改已安装的清单后需重新加载并启用。

清单上限 64 KiB，入口文件上限 64 MiB。单个插件内不允许重复关键词。不同插件的命令冲突时请先停用冲突方；若恢复旧目录后同时出现两个已启用的同名命令，冲突命令暂停使用。加载失败的原因在插件管理中显示。

## 调用协议

- 长按中键打开「选中内容」面板后，已启用且无冲突的命令会排在翻译和本地文件搜索之后。顶部筛选框按插件名称、命令标题和关键词筛选。只有用户执行命令后，面板才把备选区的当前原文作为 `input` 传给插件，保留空格和换行，不附加筛选词。选区中的 `/`、`quit` 等按普通文字处理。多选列表项时传入的是用换行分隔的显示名称。面板最多接收 16,384 个字符，在线翻译的长度限制独立计算。
- 不会在扫描或输入过程中运行插件。只有用户明确选择完整命令时才启动一次短进程，工作目录是插件目录。`/` 和不完整的前缀用于列出或补全命令，先输入更多字母可缩小范围。
- `/关键词` 和补全后的 `/关键词 ` 都是空参数，按 `on_empty` 处理。带参数时，以第一个空白字符为分隔符，后面的内容原样作为 `input`，包括引号、连续空格和标点。即使剩下的内容全是空格也属于显式参数。文件搜索模式下 `/` 仍属于文件查询，不进入插件模式。
- 仅输入前缀、列出命令、筛选和补全不会读取剪贴板。预览时筛选框定位到完整的 `/关键词`，例如 `/upper` 不会选中 `/upper2`。修改筛选词可以改用其他操作。选区或剪贴板里的 `quit`、`/upper` 只作原文。
- 标准输入为一个 UTF-8 JSON 对象，末尾换行，然后关闭 stdin。主程序不额外传递搜索历史、剪贴板或设置。**不要**把 `input` 交给 shell 或动态代码求值。

```json
{"api_version":1,"command":"slug","input":"Hello  World"}
```

- 成功时退出码为 0，标准输出写一个 UTF-8 JSON 对象，且只含一个非空字符串字段 `text`。可含换行，不可含 NUL。可预期的输入错误也用退出码 0，返回 `error` 而非 `text`。

```json
{"text":"hello-world"}
```

```json
{"error":"请在 /slug 后输入文字"}
```

- 不要往 stdout 写横幅、进度条或日志。输出总上限 64 KiB（含 JSON 编码）；非零退出码按失败处理，可把简短原因写到 stderr。程序异常、输出无效、超时都会在界面提示。
- 结果只作为文字显示，不解释成系统命令。Ctrl+Enter 或「复制结果」复制全文。单行且不超过输入框长度的结果可以回车回填，编辑前不会作为命令执行。多行或过长的结果请复制。
- 超时时间 10 秒。插件适合短任务：Esc、编辑输入、隐藏窗口会取消任务，结束时清理关联的子进程。不要依赖子进程常驻。若需要保留数据，请自行管理数据文件。
- EXE 可以用任意语言编写，直接读 stdin、写 stdout，遵守相同的 JSON 协议即可。不能使用 `.bat` / `.cmd` 作为插件入口；它们仍可通过普通应用搜索打开。

## 安全和排查

这是独立进程，**不是权限沙箱**。插件可以使用当前用户的文件、网络和环境变量。启用前请检查整个目录及其来源。rtools 用目录路径、清单及入口内容校验已启用的版本，运行前还会再次核对；不会验证其他依赖文件或提供发布者认证。

- 看不到命令：检查文件夹层级、清单格式、开关与冲突信息。修改文件后重新加载并确认启用。
- PowerShell 运行失败：使用系统的 Windows PowerShell，禁用交互和个人配置文件，不修改系统脚本执行策略。若策略不允许运行该脚本，请使用符合本机策略的脚本或 EXE。
- 中文乱码或提示 JSON 无效：检查脚本源文件编码，并像例子一样显式使用 UTF-8 读写标准流。避免让任何额外输出混入 stdout。
- 停用不会删除文件。卸载时先停用，再移走相应文件夹并重新加载。
