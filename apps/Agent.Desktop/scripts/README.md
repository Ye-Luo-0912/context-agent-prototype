# Agent.Desktop 验证工具

两层自动化验证，加人工截图。**不需要模拟鼠标**：所有控件接线验证都在应用进程内触发。

## 一条命令全跑

```powershell
pwsh -File apps/Agent.Desktop/scripts/verify.ps1
```

依次执行：构建（0 警告 0 错误）→ 无界面自检 → 控件事件探针。任一失败返回非 0。

常用参数：

| 参数 | 作用 |
|---|---|
| `-NoBuild` | 跳过构建，只跑验证 |
| `-SkipProbe` | 只跑自检（不启动窗口，最快） |
| `-Workspace <path>` | 探针使用的工作区（默认 `D:\agent-lab\ui-v19\workspace`） |

## 只跑自检

报告默认**按检查方法分组汇总**（34 行），失败时再列出失败明细。
要看全部 107 条明细：设 `AGENT_SELFCHECK_VERBOSE=1` 后重跑。

```powershell
pwsh -File apps/Agent.Desktop/scripts/self-check.ps1 [-NoBuild]
```

自检特性：不开窗口、不连宿主、`LOCALAPPDATA` 临时指向 `%TEMP%` 沙箱（跑完删除），因此**不会触碰真实的 transcripts / ui.json**。

退出码：`0` 全通过 / `1` 有断言失败 / `2` 自检自身异常 / `3` 超时。

## 单独跑某个控件探针

```powershell
apps\Agent.Desktop\bin\Debug\net10.0\Agent.Desktop.exe `
  --workspace <工作区> `
  --ui-probe <动作> `
  --probe-out result.txt
```

可用动作：

| 动作 | 验证什么 | 前置条件 |
|---|---|---|
| `toggle-change-group` | 变更页分组头的点击 → `IsExpanded` 翻转 | 抽屉打开在「变更」页且已读到变更日志 |
| `toggle-log-filter` | 日志页过滤勾选 → `LogErrorsOnly` 翻转 | 抽屉打开在「日志」页 |
| `cycle-inspector-width` | 「⇔」按钮 → `InspectorWidth` 变化 | 抽屉已打开 |
| `toggle-tool-row` | 工具行点击 → `IsExpanded` 翻转 | 当前会话里有工具行 |
| `stop-turn` | 「停止」按钮 → 取消态变化 | 见下方说明：自动化下通常返回 SKIP |
| `file-suggest` | `@` 候选能筛出文件并采纳插入 | 工作区已绑定（握手后） |
| `file-suggest-open` | 只打开 `@` 候选面板（配 `--probe-hold` 截图） | 同上 |
| `composer-features` | 斜杠命令生效 + 本机路径插入与来源说明 | 工作区已绑定 |
| `transcript-bench` | 注入 1500 行量重排/滚动与实例化数量 | 不需要宿主 |
| `transcript-host-diag` | 诊断对话区控件能否被找到（名字作用域 vs 可视树） | 不需要宿主 |
| `approval-layout` | 造一条内存待审批项，核对「停靠底部」布局 | 不需要宿主 |
| `slash-suggest-open` | 只打开 `/` 命令候选面板（配 `--probe-hold` 截图） | 不需要宿主 |
| `composer-running` | 把输入区摆成运行态，核对「发送 ↔ 停止」切换 | 不需要宿主 |
| `composer-ready` | 输入置为非空，核对主按钮「亮蓝可发送」外观 | 不需要宿主 |
| `composer-focus` | 激活窗口并聚焦输入框，核对卡片聚焦描边 | 不需要宿主 |
| `drop-many-files` | 插入 5 个真实文件引用，核对卡片换行与限高 | 不需要宿主 |
| `drop-files` | 走拖放入口插入一个本机文件，核对引用卡片与提交目标 | 工作区已绑定 |
| `tool-rows-sample` | 塞示例 Markdown + 3 条工具行，核对折叠态信息密度 | 不需要宿主 |
| `tool-group-sample` | 造一个 4 子调用的工具分组，核对分组头目标清单 | 不需要宿主 |
| `rich-sample` | 造一份有内容的样本对话（消息/工具分组/变更卡/提示行/审批卡），用于两种外观下逐块核对可读性 | 不需要宿主 |
| `turn-nav` | 造 3 个回合，核对回合计数与跳转夹紧 | 不需要宿主 |
| `turn-scroll` | 造 60 个回合并滚到顶部，核对「回合 x/y」跟随滚动 | 不需要宿主 |
| `status-detail` | 展开底栏诊断信息（内联面板），核对计划/成本/版本 | 不需要宿主 |
| `inspector-tabs` | 检查抽屉前三个页签为 变更/验收/工件，更多入口存在 | 不需要宿主 |
| `undo-quote` | 引用后撤销按钮可见且点击恢复草稿 | 不需要宿主 |
| `search-esc` | 搜索框 Esc：关闭、清空、焦点回对话区 | 不需要宿主 |
| `search-nav` | 搜索命中计数、首个自动命中、上下跳转、无匹配、关闭清空 | 不需要宿主 |
| `tab-order` | Tab 不进入对话区、列表内按 Tab 直接跳出 | 不需要宿主 |
| `transcript-keys` | F6 聚焦对话区、↑ 移动选中、选中无可见底色 | 不需要宿主 |
| `reading-width` | 助手正文有 MaxWidth 阅读栏上限（窗口再宽不拉满） | 不需要宿主 |
| `toggle-tools-key` | 真抛一次 Ctrl+Shift+E，验证一键展开/收起工具输出 | 不需要宿主 |
| `copy-last-key` | 真抛一次 Ctrl+Shift+C，用提示文案证明快捷键接线生效 | 不需要宿主 |
| `project-more` | 项目行的「…」存在且菜单含置顶/切换/打开/清空 | 不需要宿主 |
| `conversation-more` | 侧栏会话行的「…」存在且挂着重命名/移除两项（历史为空时 SKIP） | 不需要宿主 |
| `code-copy` | 渲染一个围栏代码块，核对「复制」按钮存在且点击后状态变化 | 不需要宿主 |
| `theme-setting` | 走设置页真实路径切外观，核对立即生效 + 已记住 + 文案不再提重启 | 不需要宿主 |
| `theme-switch` | 运行时切换外观（暗→亮），核对代表控件的实际笔刷变化 | 不需要宿主 |
| `banner-ttl` | 设一条提示横幅并等到超过 TTL，验证**视图计时器真的调了清扫**（约 10 秒） | 不需要宿主 |
| `jump-with-approval` | 同时出现待审批区与「回到底部」按钮，核对停靠顺序不重叠 | 不需要宿主 |
| `fence-blocked` / `fence-released` | 设置/解除恢复栅栏，核对横幅与「解除」提示 | 不需要宿主 |
| `layout-diag` | 打印关键控件几何/可见性/父链，排查「探针 PASS 但看不见」 | 不需要宿主 |
| `jump-to-bottom` / `jump-to-bottom-hold` | 长会话滚到顶部：核对「回到底部」出现、点击后隐藏 | 不需要宿主 |
| `expand-change-diff` | 展开一条变更的逐行 diff | 变更日志里有带 `old_content_artifact` 且有路径的条目 |
| `load-tool-artifact` | 把工具行的完整输出读到卡片内 | 会话里存在带 `artifact_ref` 的工具行（自动化下常返回 SKIP，改由自检覆盖） |

退出码：`0` 通过 / `1` 失败 / `2` 前置不满足（SKIP，不算失败）。

未知动作会把可用动作列在结果文件里。

''### 探针注入的边界

`approval-layout` 会在内存里造一条待审批项用于核对布局。它**不是授权入口**：命令体为空、不写存储、不连宿主，只在探针进程存在。

### `--probe-tab <0-6>`'

探针运行时让抽屉停在第 N 页（0 详情 / 1 变更 / 2 工件 / 3 日志 …）。用参数而不是改 `ui.json`；探针跑完会把偏好文件还原，**验证流程不改动用户设置**。

### `--probe-hold <秒>`'

探针算完结果后不立即退出，保留窗口若干秒，便于真机截图确认视觉结果（到点自行退出，不留孤儿进程）。

### `stop-turn` 的限制（实测）

这个动作会自己提交一个长任务来造前置，但在自动化环境里**始终返回 SKIP**：提交本身成功（`RanToCompletion`、无异常），但进程内的快照刷新不会把 `TurnRunning` 变成 true——`TurnRunning` 取自快照的 `continue_readiness`，而窗口聚焦的任务与该回合不同步。

已排除的原因：`Thread.Sleep` 阻塞 UI 线程（已改为 `await Task.Delay`）、提交失败（已捕获异常，无异常）、按钮触发方式（已改为 `Command.Execute`）。

**结论**：这个交互目前只能人工验证——发一个长任务，点「停止」，确认状态栏从「已请求取消」走到「已确认取消（屏障已过）」。

## `xaml-tree.ps1`：XAML 结构取证

改这段 XAML 时反复因为「数错标签归属」把文件改坏，所以有了这个工具：

```powershell
pwsh -File apps/Agent.Desktop/scripts/xaml-tree.ps1 -Path apps/Agent.Desktop/MainWindow.axaml -Name TranscriptItems -Children
```

输出目标元素的完整祖先路径、自身开闭行号、以及（带 `-Children` 时）直接子元素范围。它会警告标签不匹配，能立刻发现改坏的结构。

## 为什么不用鼠标模拟

合成鼠标点击在这个应用上**不可靠**：同一个控件快速点击常失败、慢点击也可能不命中，而同一次点击换到别的控件又能成功。历史上这导致多轮「点了没反应」的误判，实际代码是好的。

`--ui-probe` 改为在应用进程内找到控件并 `RaiseEvent`／改控件状态，跳过「指针能不能送到」这个与功能无关的环节。

注意：`CheckBox` 是 `ToggleButton`、按钮也可能由 `Command` 驱动——这两种情况直接抛 `ClickEvent` 都**不会**触发实际行为（勾选逻辑/命令执行都在 `OnClick()` 里）。因此 `toggle-log-filter` 改为设置 `IsChecked`，`stop-turn` 改为直接 `Command.Execute`。

## 自检覆盖的断言（30 条）

大致分四类：

1. **回合与事件链路**：结束卡渲染（有/无起始时间）、事件泵在队列替换后继续、连续 40 条事件仍上屏、上一代会话的泵不污染当前状态、畸形事件不打断链条；
2. **图片**：可预览判定（含命令行里出现路径）、可见性三态、尺寸解析（PNG 头 / 非图片返回 null）、大图浮层三态；
3. **变更与投递**：改动卡正反两面、生命周期事件不自行建行、投递状态只更新同一行、变更分组折叠与统计；
4. **失败摘要**：折叠态显示、展开不重复、成功不显示；\n5. **工件续页**：无游标时明说已到末尾、有游标时给出下一页起点字节。

'## 必须人工验证的清单

自动化覆盖不到的操作系统级交互，改动涉及这些时请手动走一遍：

### 拖放文件到输入框

1. 从资源管理器拖 1 个文件到输入框上方 → 应出现「可放置」光标，松手后目标里出现 `@相对路径`
2. 一次拖 2 个文件 → 两条路径都插入
3. 拖入工作区外的文件（如 `C:\Windows\notepad.exe`）→ 插入绝对路径，且说明写「可能在工作区外…不是宿主工件」
4. 重复拖同一文件 → 不重复插入，说明写「已在目标里」

说明：OLE 拖放是跨进程数据通道，无法用合成事件模拟；上面 1–2 只能人工确认，3–4 的处理器逻辑已由自检覆盖。

### 滚动与手感

1. 长会话里用滚轮连续滚动 → 不应卡顿或跳回
2. 向上翻阅读历史时不抢滚动；回到底部按钮可用

'''## 变异测试（证明断言会失败）

`scripts/mutation-check.ps1` 把已验证有效的变异固化成清单（**37 条**）：每条「改产品代码 → 期望指定断言失败 → 自动还原」。
某条变异**没能**让目标断言失败，就说明那条断言退化了（自证 / 场景未驱动）。

```powershell
pwsh -File scripts/mutation-check.ps1            # 跑全部 37 条（约 33-36 分钟）
pwsh -File scripts/mutation-check.ps1 -DryRun    # 只列清单
pwsh -File scripts/mutation-check.ps1 -Only 审批短号
pwsh -File scripts/verify.ps1 -Mutations         # 常规验证顺带跑变异
```

还原是逐字节核对的：只要一次还原不完整，脚本立刻报错退出，不会把半改状态留在工作树里。

## 自检断言的两类"假覆盖"'

''## 检查占位词漂移

`scripts/check-vocabulary.ps1` 拦"约定之外的第五种说法"。约定（`MainWindowViewModel.cs` 顶部注释同步）：

| 词 | 含义 |
|---|---|
| 未连接 | 连接不存在 |
| 未读取 | 本机还没去读（点「刷新」可改变） |
| 未报告 | 宿主/服务端没提供该字段（拿不到） |
| 不可用 | 某项能力当前不可用（如剪贴板失败） |

只查字符串、跳过注释行。已接入 `verify.ps1`。

## 检查「派生属性没人通知」

`scripts/check-vm-notifications.ps1` 扫 ViewModels：找表达式体属性（引用字段/集合），
却找不到对应 `Raise(nameof(X))` 的那些。

它是**闸门**：有 12 条已知误报基线（不可变派生），基线外一旦出现新条目就 `exit 1`。
误报要加基线并写明"为什么不可变"。`-List` 可看全部待复查。

已接入 `verify.ps1` 作为预检查。

## 改文件用 `patch-file.ps1`，别直接 Replace'

`(Get-Content -Raw).Replace(...)` 锚点不匹配时**静默不生效**——构建照过、断言照绿，只有真机才看得出没改。
本项目已踩过三次（断言锚点 ×2、计时器调用点 ×1）。

用法：`pwsh -File scripts/patch-file.ps1 -File <路径> -From <原文> -To <新文> [-Expect 1] [-DryRun]`

命中 0 次或多于期望次数都直接 `exit 1`，并提示先打印原文核对缩进。

- **恒真断言**：条件与被测输入无关（例：插入 `two.txt` 却检查 `notepad.exe` 不存在），
  永远 PASS。`scripts/scan-assertions.ps1` 按机械规则筛一遍，再去人工复查。
- **断言错位**：断言躺在名字不相符的方法里。守卫只能拦重名，拦不住错位，只能人工复查。

## 截图工具的两个坑'

1. `Shot` 用 `PrintWindow(hwnd)`——只抓窗口自身表面，**弹层（Flyout/Menu/ToolTip）拍不到**。
   需要拍弹层时用 `scripts/capture-screen.ps1`（截屏幕区域）。
2. 屏幕截取要求窗口在**最前**且未被遮挡，否则拍到的是遮挡它的窗口。
   又因为激活窗口会触发弹层 light-dismiss，所以拍弹层的更稳做法是**别用弹层**：
   底栏诊断信息已经改成内联面板（`status-detail` 探针可直接拍到）。

## 人工截图仍然需要的地方''

视觉布局（间距、颜色、字号、信息层级）和真实鼠标手感无法自动验证。改动涉及这些时仍需真机截图确认。
