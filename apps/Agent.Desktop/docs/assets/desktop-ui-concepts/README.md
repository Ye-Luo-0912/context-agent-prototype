# Focus Agent 桌面 UI 设计参考

这套深色设计稿用 `billing-service` 的「修复跨日结算」串起一次操作，从发出任务、审批写入、核对变更和测试，到关掉窗口后续接。项目、路径、命令输出和用量均为示例。图片由内置 ImageGen 生成，下面的文字可作为布局、尺寸和状态文案的参考。

## 页面和操作

| 参考图 | 布局与主操作 | 展开后可看 |
| --- | --- | --- |
| [01 工作台](01-workbench.png) | 左侧是项目、会话、新对话和搜索。中间固定任务标题和输入框，文件读取默认折叠成一行。 | 点「读取了 2 个文件」看文件与工具结果，点「检查」看任务详情。输入框 <kbd>+</kbd> 集中附件和文件选择，仍可直接键入 `@` 和 `/`。 |
| [02 写入审批](02-approval.png) | 待处理请求停靠在输入框上方。先显示宿主给出的风险、工具、目标和作用范围，再给等宽的「拒绝」「允许一次」。 | 「查看参数」展开本次请求的参数。提交决策后显示回执等待状态，按宿主反馈显示生效、过期或失效。 |
| [03 变更与验收](03-review.png) | 对话中的文件变更摘要打开可拉宽的审阅区。左边选文件，右边读带行号的统一 Diff。 | 代码上方标明旧版与当前内容的来源。验收回执可查命令、结果、适用范围和原始输出。 |
| [04 历史与续接](04-history-resume.png) | 查找本机对话后，右侧预览当前选中的任务、工作区及检查点。 | 「查看记录」可先读历史。宿主确认就绪后启用「继续原任务」，沿用任务身份和可确认的剩余预算。 |
| [05 工件与上下文](05-artifacts-context.png) | 从工具行打开工件，同一检查抽屉内切换「上下文」「日志」。 | 预览注明来源、完整或截断状态，分页、读尾部、复制正文就地完成。上下文只展示已有投影，缺失字段用「未报告」。 |
| [06 设置与状态](06-settings-status.png) | 一列常用设置，覆盖深浅主题、宿主连接、MCP 和审批模式。 | 审批记录、账目、事件流状态和原始日志集中在二级视图。计费明细标注已披露和缺少回执的请求数。首次切换 MCP 配置时提示重新连接后生效。 |
| [07 控件与状态](07-components.png) | 发送、查看、审批的控件样式，以及默认、悬停、焦点、禁用状态。 | 状态始终有文字和图标，色板用于区分主操作、等待、通过和错误。 |

## 布局和样式

- **尺寸**　以 1600 × 1000 的桌面画布构图。实现时侧栏可从 224 DIP 起步，阅读栏建议限制在 720–760 DIP。普通检查抽屉可取 360–440 DIP，审阅 Diff 时可以拉到窗口内容区的一半左右。窗口收窄时先折叠抽屉，输入框始终跟随对话区底部。
- **层级**　用深炭色 `#111716` 做背景，`#1C2724` 用于输入框与详情面板，细分隔线用 `#2B3833`。普通对话、日志摘要和设置项尽量平铺。页面标题约 24 DIP，正文 14–15 DIP，辅助文字 12–13 DIP，路径和代码使用等宽字体。
- **按钮**　薄荷绿 `#9CE7C5` 用于当前区域的主要操作。次要操作用描边或文字按钮。审批的两个按钮大小相同。按 8 DIP 间距布置，圆角 8 DIP，图标按钮的点击区建议至少 32 DIP。悬停轻微提亮，键盘焦点有 2 DIP 描边，禁用动作附上原因。
- **输入框**　发送与停止共用主操作位。在宿主允许提交的空闲状态显示发送，运行时显示方形停止图标。可移除的附件条能标明本机路径或宿主工件。保留 <kbd>Ctrl</kbd>+<kbd>N</kbd> 新对话、<kbd>Ctrl</kbd>+<kbd>K</kbd> 搜索及 <kbd>Ctrl</kbd>+<kbd>J</kbd> 检查抽屉。

## 状态如何落到界面

| 场景 | 建议呈现 |
| --- | --- |
| 未选工作区 | 主区给「选择工作区」一个入口。连接中断时保留草稿，主区只显示一条连接提示及相应动作。 |
| 输入进展 | 按回执分别显示「已受理」或「已应用」。只有宿主提供相应进度时才显示具体步骤或计数。 |
| 审批 | 只在请求仍有效时启用两个按钮。「允许一次」随请求 ID 发回宿主，保留一次调用的作用范围。 |
| 停止与恢复 | 宿主报告清理时显示「正在清理」。当前状态需要恢复时禁用继续并露出原因。未知副作用保留待核对状态，等宿主确认。 |
| 验收与收尾 | 分别显示「答复已提交」「验收通过」「任务待复核」。回执过时或证据缺失时标明原因。「已完成」跟随持久任务状态。 |
| 续接与预算 | 「检查点已核验」和「可续接」分别来自检查点校验和宿主就绪状态。预算缺失显示「未报告」。 |
| 搜索与诊断 | 无匹配、仍在加载和记录覆盖不全各有文案。缺少供应商扣减回执的条目以「未披露」呈现。 |

验收回执区和历史页的续接摘要是待接线的设计。现有 Avalonia 应用已有对话、审批、Diff、本机历史、工件和检查抽屉。桌面搜索覆盖项目名、对话目标及本机备注，命名会话继续时由宿主核对检查点。主项、补充检查和证据状态可以沿当前任务队列中的「验收范围投影」完善。 [桌面主窗口](../../../MainWindow.axaml) · [客户端契约](../../../../../clients/dotnet/Agent.Client/WorkDto.cs) · [会话指南](../../../../../docs/AGENT_RUNTIME_SESSION.md) · [当前任务队列](../../../../../docs/NEXT_TASKS.md)

## 交互参考

- 从 Claude Code Desktop 借鉴可隐藏的详情面板和按文件审阅 Diff。Focus Agent 将详情入口放在任务标题右边。 [Claude Code Desktop](https://code.claude.com/docs/en/desktop)
- 从 Cursor 借鉴输入框里的中断入口和独立 Diff。Focus Agent 的历史页给出原任务续接入口。 [Cursor Agent](https://cursor.com/help/ai-features/agent)
- 从 VS Code Agents 借鉴审批前先查看工具参数、对象和命令，以及从会话打开 Changes 视图的做法。 [工具审批](https://code.visualstudio.com/docs/agents/run/tools) · [Agents 窗口](https://code.visualstudio.com/docs/agents/run/agents-window)

## 生成提示词

<details>
<summary>展开内置 ImageGen 提示词</summary>

先按草稿提示词生成一张风格参考图。然后将草稿作为输入图，将通用提示词与对应画面的提示词合用。工作台和设置页使用了附后的局部编辑提示词。

### 风格草稿

```text
Use case: ui-mockup. Asset: one high-fidelity original product-design reference for Focus Agent, a native Windows desktop coding agent. Create a single sharp, full-bleed, front-view, wide 16:10 desktop application screenshot, with the canvas completely filled by the UI. Use 1920x1200 proportions. No device, perspective, poster heading outside the window, watermark, or collage. The genuinely buildable visual system uses a charcoal base #111716, side navigation #151D1B, main work area #121918, raised surfaces #1C2724, hairline boundaries #2B3833, ivory text #E9F2ED, readable gray-green secondary #A6B6AD, a restrained seafoam accent #9CE7C5, amber #F2C37D for attention, green #7BD9A7 for verified success, and muted coral #F3908A for failures. Matte opaque surfaces, no gradients or glass. Clean Segoe UI-like simplified Chinese type and legible monospaced paths. Short precise Chinese labels rendered verbatim, no invented filler. 8 px spacing system, 8 px corners on controls and 10 px on cards, 1 px understated dividers, line icons with consistent stroke. Deliberate visual asymmetry and calm density. Text remains clear at desktop screenshot scale, with no overly tiny text. Distinct product mark: two simple offset seafoam outline brackets before Focus Agent, inside the unified Windows title bar. Standard Windows controls top-right. Use the same project "billing-service" and task "修复跨日结算" throughout these design references.
Screen 01, active coding workbench. Layout has a shallow 44 px title bar, a side navigation rail 252 px wide with text, fluid middle around 1100 px, and a 360 px right inspector separated by hairlines. Single bottom status line. Center the readable message column within the fluid middle. Maintain authentic desktop density, plenty of room for chat, and no enormous empty area.
Left sidebar: Below brand, one compact seafoam filled "+ 新对话" button with dark ink and one subdued outline search field "搜索对话" with "Ctrl+K". Two nav rows "工作台" selected with a slim mint left edge, and "历史". Workspace group "项目" lists selected folder "billing-service" and three indented conversations "修复跨日结算", "补充账单导出", "检查舍入规则"; selected conversation is an outlined darker mint-tinted row. Footer gear and "设置与状态".
Top of main column: small project breadcrumb "billing-service  /  对话", prominent title "修复跨日结算" at 25–28 px, small live dot and "运行中" at its right. Main column sequence, no avatars taking up space: right-aligned quiet user panel "修复跨日结算，保留同日计费行为。" with status "已应用"; left-aligned "Agent" reply "已找到结算窗口的边界判断，正在检查测试用例。"; a grouped tool log "读取了 2 个文件" then two compact expandable rows with check icons for "src/billing.rs" and "tests/billing.rs"; a slim processing row for "检查测试用例" with live dots; an optional subtle collapsed tool log labeled "查看输出". Strong vertical rhythm, functional content only.
Pinned at bottom: comfortable bordered composer with an @ reference chip "src/billing.rs" and magnetically aligned remove ×, blank field "补充任务要求…", compact toolbar with paperclip, @, slash, a small permission dropdown "逐次确认" at left and one clear square-inside-circle stop control on the right, accessible label "停止本轮".
Right inspector in quieter background, top heading "检查" followed by horizontal tabs "任务", "变更", "工件", with "任务" selected. Show "当前目标" / "修复跨日结算", "保留条件" / "同日计费行为", and "当前指令" / "修复跨日结算，保留同日计费行为。", then an unobtrusive outlined state box "计划进度" / "未报告". At bottom of window, slim connection bar "本地宿主已连接" and right aligned "诊断". Keep cross-column alignment meticulous and make this convincingly an actual polished desktop design, not an advertising illustration.
```

### 定稿共用风格

```text
Use case: UI mockup. Generate a polished, original Focus Agent Windows desktop product reference. Input image 1 is our own early draft. Use it only for identity, dark palette and icon language. Make an appreciably calmer, cleaner design, retaining the "Focus Agent" wordmark and the two offset seafoam brackets. Our own design, no third-party brand artwork. Render one front-on full-bleed 16:10 app screenshot filling the entire canvas, pixel sharp, no poster margin or device frame, with native Windows controls in the 42px title bar. Visual system: opaque deep charcoal #111716, sidebar #151D1B, workspace #121918, subtle raised #1C2724, hairline dividers #2B3833, ivory text #E9F2ED, secondary #A6B6AD, a single seafoam accent #9CE7C5, amber #F2C37D for attention, green #7BD9A7 for verified success, coral #F3908A for failures. Matte flat colors, clean simplified Chinese system sans and optically clear monospace. Title 23px, body 14–15px, metadata 12px. Use 8px rhythm, 8px corner radius, simple outline icons. Keep chat on a flat surface; limit borders to inputs, interactive panels and critical state. Use precise simplified Chinese labels given below, no additional filler.
Shared shell for app screens: a 218–230 px sidebar (about 14 percent width) and 42px title bar. In sidebar: small "+ 新对话" as one mint button, understated "搜索" with Ctrl+K, subtle "项目", folder "billing-service", and indented sessions "修复跨日结算", "补充账单导出", "检查舍入规则". Use a subtle tinted selection bar on a single row. At bottom of sidebar: "历史" and "设置". No standalone icon rail or extra permanent footer. Wherever chat is visible, keep its main header under the title bar with title "修复跨日结算", one task-level status, and a small right-edge control "检查". The same project and task example tie all screens together.
```

### 01 工作台

```text
Design the simplified main workbench, a two-column shell with the right inspector fully closed. Center a 700–770 px wide transcript lane and use comfortable margins. In the header put "修复跨日结算", a petite seafoam live dot next to "运行中", and the outline drawer control "检查" at the far right. No wide right panel.
Main lane: user bubble at right "修复跨日结算，保留同日计费行为。" with small below-bubble "已应用". On left open text "Agent" and "已找到结算边界，正在检查测试用例。" Under it, a single borderless expandable tool group row with a chevron and label "读取了 2 个文件". Stay folded, one row. Below, a slim progress row with small live dots labeled "检查测试用例". Show a small believable inline tooltip at most, and give the messages deliberate vertical spacing.
Dock a modest-height composer at the bottom aligned with the transcript. Visible referenced path pill "@ src/billing.rs" with ×, placeholder "补充任务要求…", only a plus icon for add and chip "逐次确认" with chevron on the left, a small mint square-in-circle icon with "停止本轮" on the right. Composer is a single card with quiet border and focus. Put "本地宿主已连接" as tiny status at the bottom under Settings in sidebar if space. The core visual impression: a reduced, fast specialist chat workspace with readable typography, dominated by the content rather than bars or cards.
```

### 02 写入审批

```text
Design the same two-column chat workspace, with the inspector fully closed, paused at one inline approval. Header displays single amber pause status "等待审批". Status appears once in the header. Transcript lane 760px centered. User says "修复跨日结算，保留同日计费行为。" Agent plain text says "准备修改结算边界判断。". Skip decorative cards.
Immediately above composer, make one prominent inline approval card, around 200px high, charcoal with a muted amber leading border. At its top include compact shield icon, exact title "允许修改文件？", and small amber label "工作区写入". Show three compact aligned rows: "工具" | "edit.patch", "目标" | "src/billing.rs", "范围" | "本次调用". Show discreet chevron text "查看参数" directly under these. Card footer shows the two equal-width side-by-side buttons of equivalent contrast and visual weight, "拒绝" and "允许一次", both compact outlined buttons, no filled bright approval button, and clear focus ring on “拒绝” only. No third choice. No claim that write has already happened. Composer remains visible below the card as one muted area with placeholder "输入消息…", permission chip "逐次确认", and a muted neutral stop affordance. The screen naturally directs attention to the actual action, target and two user decisions.
```

### 03 变更与验收

```text
Design the change-review screen of the same app, reached through a small changed-files summary in the chat. Window content: 14% sidebar, 34% quiet left conversation, 52% expanded work pane with a fine draggable divider. Header in chat "修复跨日结算" and single amber status "待复核". Chat body: original user message "修复跨日结算，保留同日计费行为。"; Agent "已更新结算边界，并运行了回归测试。", small "答复已提交", then single compact entry "2 个文件已变更" with arrow indicating that it opened the pane. One modest chat composer at bottom.
Right work pane: header tabs "变更 2", "验收", "工件", first tab active with short seafoam underline, discreet close icon at far right. Simple two-file list, selected "src/billing.rs" then "tests/billing.rs". Unified readable monospaced diff with line numbers, calm desaturated coral and green line highlights, explicit minus and plus symbols, sample exactly "- if end.hour() < start.hour() {" then "+ if end.date() > start.date() {" then a neutral context row "    apply_next_day_rate();" and closing brace. Above code show small source label "旧版：宿主工件 · 当前：本机工作区".
Below diff, a compact verification summary headed "验收回执" with two text-backed green check items "跨日结算" and "同日计费保持", showing "通过" once per row. One small ghost link "查看回执", and tiny monospaced "cargo test --test billing" beneath the rows. Keep "待复核" in the header and avoid any visual that asserts task completion. A clear code review surface with obvious hierarchy and no developer dashboard noise.
```

### 04 历史与续接

```text
Design the local history and checkpoint resume view. Keep common shell with "历史" selected in left sidebar. Inside the main body, put title "历史" and a wide but modest search field containing "结算", then a filter dropdown "本机对话". Below, split body into a simple result list (about 55% of main area) and an open selected-session detail view (45%), use a divider, no floating modal. Results grouped under "最近". Show three rows "修复跨日结算" with "可续接", "检查结算舍入" with "已完成", "复核结算记录" with "需处理"; no other badges. Selection row calm mint-tinted, one line preview and small time at right.
Detail view on right is clean with heading "修复跨日结算", project label "billing-service", and green check text "检查点已核验". Show three key/value pairs "任务" | "7c32…", "上次进度" | "测试用例已读取", "请求预算" | "剩余 12 次". Show a short neutral sentence "继续时接回这个任务和工作区。". At the bottom of detail pane give one outlined "查看记录" and one mint filled "继续原任务". The detail is only for the currently selected healthy session. This action resumes a verified task, with no rollback, reset or replay labels. Minimal sufficient content with lots of breathing room. Do not draw extra charts, data cards, or settings on this page.
```

### 05 工件与上下文

```text
Design an on-demand inspector with artifact preview, preserving the chat on the left. Sidebar 14%, chat 48%, inspector about 38%. Chat header "修复跨日结算", neutral "待复核". Show a short Agent reply "测试输出已保存。", and one compact expandable tool row "cargo test --test billing" followed by small outlined attachment link "打开测试输出". Keep a quiet composer anchored at the bottom.
Inspector title "检查", close icon, tabs ordered "工件", "上下文", "日志"; "工件" selected. At top show selected reference "billing-test.log" in monospace and trusted source label "宿主工件". Below, show an elegant text output panel, not a giant black terminal, with small line numbers, aligned:
"running 2 tests"
"test settles_across_days ... ok"
"test keeps_same_day_rate ... ok"
"test result: ok. 2 passed"
Use readable font, no additional nonsense code. Under preview show "第 1 页 · 仍有内容" and subtle compact toolbar with "下一页", "尾部", "复制正文". Draw only one output pane. Context and Logs are collapsed behind their tabs, with no tokens or metadata spilling into the transcript.
```

### 06 设置与状态

```text
Design the same Focus Agent app's Settings view. Keep shared sidebar and Windows shell, "设置" selected at bottom. No chat and no permanent inspector in this view. Center one main settings column 700–840px wide. At top title "设置与状态" and simple tab bar "常用" and "诊断", "常用" selected. Flat preference rows with hairline separators; labels on left and controls aligned to the right. Exactly three quiet groups:
"外观" with row "主题" and segmented buttons "深色" (selected) and "浅色".
"本地宿主" with row "连接" and check label "已连接" with a ghost button "重新连接"; second row "MCP 配置" with "未配置" and secondary button "选择配置".
"权限与运行" with "审批模式" and dropdown "逐次确认"; "审批记录" with a subtle chevron; "请求与用量" with "查看账目" chevron. Under request row small secondary line "2 次扣减未披露" for illustration, no currency numbers.
Small mint highlight in active tab and one control only. Do not use oversized cards, graphs, switches for destructive actions, or vendor logos. Maintain typography, matte surfaces and exact appearance of the common sidebar.
```

### 07 控件与状态

```text
For this image only, render a clean design-system component reference sheet, using the same Focus Agent visual language. The entire canvas is a full-bleed 16:10 matte charcoal sheet with a slim header "Focus Agent · 控件与状态" and no app sidebar. Create an editorial grid with three clear groups separated by quiet vertical dividers. Show actual-size components at generous scale, carefully aligned; avoid a render of multiple full screenshots.
Left group heading "按钮": a mint filled button "发送", neutral outlined button "查看变更", and pair of equal-width "拒绝" and "允许一次". Below show the same compact primary “继续原任务” button in four visual examples with labels "默认", "悬停", "焦点", "禁用". Focus uses a precise double hairline or 2px high-contrast visible outline.
Middle group heading "运行状态": six sparing text-backed small status samples, "运行中", "等待审批", "正在清理", "需要恢复", "待复核", "已完成". Distinguish them with icon and wording, not just color. Below show quiet empty-state text "未报告" next to small info icon and a tiny disabled "继续原任务" next to amber "需要恢复".
Right group heading "输入与层级": one compact real composer preview with placeholder "输入消息…", one removable file pill "src/billing.rs" with ×, plus button and "逐次确认" dropdown at bottom left, small seafoam send arrow at bottom right. Beneath it show six neat swatches titled "主题色": #111716 #1C2724 #9CE7C5 #F2C37D #7BD9A7 #F3908A with their exact hex codes in readable small mono type.
Make this an implementation-oriented visual reference, restrained and accessible, with actual Chinese controls readable. No lorem ipsum, decorative hero art, or overly rounded bubbles.
```

### 01 局部编辑

```text
Use case: precise UI mockup edit. Edit existing Focus Agent Windows reference screenshot, using input image 1 as the edit target. Keep the exact original branding, Chinese labels, palette, sidebar, native window border, title, user message, timestamp/status, and bottom composer. The right panel stays fully closed.
Make a targeted simplification in the middle transcript only: completely remove the floating tooltip below the processing row that reads "正在运行第 1/3 个测试用例…", including its pointer, outline and text. Use the same clean matte workspace background there. No count, percentages, checklist, or popup for progress. Flatten the assistant message into plain text on the workspace without a card border. Flatten the two tall tool cards into only two compact 34px rows on the workspace without boxed tinted backgrounds. Exactly "读取了 2 个文件" with a subtle chevron and file icon and then "检查测试用例" with three small progress dots. Align the rows and assistant message on one common left edge inside the same current lane. Preserve their Chinese text and existing visual hierarchy. No new labels, no fake text, no graphical embellishments. Make the whole screenshot crisp and undistorted, same original 16:10 crop. The result is a polished minimal product reference.
```

### 06 局部编辑

```text
Use case: precise UI mockup edit. Input 1 is the edit target, our own Focus Agent settings screenshot. Keep 16:10 crop, matte deep charcoal/seafoam identity, title bar, native Windows controls, sidebar, and all existing setting labels, buttons and section order. Remove the redundant task header area in the main column only: remove the project breadcrumb, "修复跨日结算", "运行中", the "检查" toolbar button, and the horizontal divider below that block. Put "设置与状态" directly below the native window title bar as the only view heading, and move the tabs and rows up to follow. Maintain generous concise settings rhythm. In sidebar keep "设置" selected at bottom and remove the bright selected border from the task row to avoid double navigation selection. Change the small text after the native title bar's Focus Agent wordmark to either blank or "设置". Keep all other content and styling precise and unchanged. No added text outside the app and no typography errors.
```

</details>
