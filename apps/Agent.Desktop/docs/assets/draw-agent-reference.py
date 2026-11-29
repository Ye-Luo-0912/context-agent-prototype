"""生成一张 Agent 桌面 UI 的**自绘参考图**（不是任何产品的截图，也不代表当前实现）。

用途：作为后续优化的目标示意图，配合 docs/AGENT-UI-BENCHMARK.md 使用。
"""
from PIL import Image, ImageDraw, ImageFont

W, H = 1680, 1040
BG = "#0F1115"
PANEL = "#15181E"
PANEL2 = "#1B1F27"
LINE = "#262B35"
TEXT = "#E6E9EF"
MUTED = "#8A93A3"
ACCENT = "#6C7BFF"
WARN = "#E0A33E"
OK = "#4EA675"

FONT = "C:/Windows/Fonts/msyh.ttc"
def f(size, bold=False):
    # msyh.ttc: index 0 regular; simhei for bold-ish fallback
    try:
        return ImageFont.truetype(FONT, size, index=0)
    except Exception:
        return ImageFont.load_default()

img = Image.new("RGB", (W, H), BG)
d = ImageDraw.Draw(img)

def rect(x, y, w, h, fill=None, outline=None, r=10, width=1):
    d.rounded_rectangle([x, y, x + w, y + h], radius=r, fill=fill, outline=outline, width=width)

def text(x, y, s, size=14, color=TEXT, bold=False):
    d.text((x, y), s, font=f(size, bold), fill=color)

def badge(x, y, s, color=WARN, w=None):
    tw = d.textlength(s, font=f(12))
    w = w or int(tw + 18)
    rect(x, y, w, 22, fill="#2A2118", outline=color, r=11)
    text(x + 9, y + 4, s, 12, color)

# ── 标题栏 ───────────────────────────────────────────────
rect(0, 0, W, 46, fill="#0B0D11")
text(16, 12, "◆ Focus Agent", 15, TEXT)
text(W - 430, 14, "自绘参考图 · 非任何产品截图 · 仅示意目标形态", 12, WARN)

# ── 左导轨 ───────────────────────────────────────────────
rect(0, 46, 64, H - 46, fill="#0B0D11", outline=LINE, r=0)
for i, g in enumerate(["聊", "史"]):
    rect(12, 66 + i * 52, 40, 40, fill=PANEL2, r=10)
    text(26, 74 + i * 52, g, 16, MUTED)
rect(12, H - 108, 40, 40, fill=PANEL2, r=10); text(26, H - 100, "设", 16, MUTED)

# ── 侧栏 ─────────────────────────────────────────────────
SX, SW = 64, 288
rect(SX, 46, SW, H - 46, fill=PANEL, outline=LINE, r=0)
rect(SX + 14, 62, SW - 28, 34, fill=ACCENT, r=8)
text(SX + 102, 70, "＋  新对话", 14, "#FFFFFF")
text(SX + 16, 110, "搜索对话…", 13, MUTED)
text(SX + 16, 146, "项目", 12, MUTED)
# 项目节点
rect(SX + 12, 166, SW - 24, 40, fill=PANEL2, r=8)
text(SX + 22, 174, "workspace", 13, TEXT)
text(SX + 34, 192, "D:\\agent-lab\\ui-v19\\workspace", 10, MUTED)
text(SX + 16, 214, "更早", 11, MUTED)
rows = [
    ("把 notes.md 第 2 行改写成一句话", "11-17"),
    ("用 fs.read 工具打开 chart.png", "11-16"),
    ("整理项目结构并给出说明", "11-16"),
    ("补一份 README 说明用途", "11-15"),
]
for i, (t, tm) in enumerate(rows):
    y = 238 + i * 34
    if i == 0:
        rect(SX + 12, y - 4, SW - 24, 30, fill="#20242E", r=6)
    text(SX + 22, y, t[:16] + ("…" if len(t) > 16 else ""), 12, TEXT if i == 0 else "#B9C0CC")
    text(SX + SW - 54, y + 1, tm, 10, MUTED)
    text(SX + SW - 26, y, "…", 12, MUTED)
# 底部工作区
rect(SX + 12, H - 84, SW - 24, 40, fill=PANEL2, r=8)
text(SX + 22, H - 76, "workspace", 12, TEXT)
text(SX + 22, H - 60, "D:\\agent-lab\\ui-v19\\workspace", 9, MUTED)

# ── 中间对话区 ───────────────────────────────────────────
CX = SX + SW  # 352
CW = W - CX - 380
rect(CX, 46, CW, H - 46, fill="#0F1115", outline=LINE, r=0)
# 顶栏
rect(CX, 46, CW, 44, fill=PANEL, outline=LINE, r=0)
text(CX + 16, 58, "把 notes.md 第 2 行改写成一句话", 14, TEXT)
badge(CX + CW - 190, 57, "已连接", OK)
badge(CX + CW - 96, 57, "待审批 1", WARN, 84)

# 消息：用户
rect(CX + CW - 470, 108, 450, 56, fill="#20242E", r=12)
text(CX + CW - 454, 120, "把 notes.md 第 2 行改写成一句话，并告诉我改了什么。", 13, TEXT)
text(CX + CW - 454, 142, "已受理，等待入账", 10, MUTED)
# 消息：助手
text(CX + 20, 186, "Agent   09:41", 12, MUTED)
text(CX + 20, 208, "已完成示例改动，要点如下：", 14, TEXT)
text(CX + 20, 232, "· 第 2 行替换为一句话", 13, "#C9D0DB")
text(CX + 20, 254, "· 保留了原有标题层级", 13, "#C9D0DB")
# 代码块（带复制）
rect(CX + 20, 282, 560, 84, fill=PANEL2, outline=LINE, r=8)
text(CX + 32, 292, "diff", 11, MUTED)
text(CX + 32, 312, "- 旧的一行", 12, "#D98C8C")
text(CX + 32, 332, "+ 新的一行", 12, "#7FBF8F")
rect(CX + 520, 290, 48, 22, fill="#242A35", r=6); text(CX + 528, 294, "复制", 11, MUTED)
# 工具行（折叠为一行摘要）
rect(CX + 20, 380, 620, 30, fill="#171B22", outline=LINE, r=6)
text(CX + 32, 386, "[读] 已读取 notes.md    3 行    [有完整输出]    v", 11, "#AEB6C2")
rect(CX + 20, 414, 620, 30, fill="#171B22", outline=LINE, r=6)
text(CX + 32, 420, "[改] 已编辑 notes.md    3 行    已提交    v", 11, "#AEB6C2")
# 审批卡
rect(CX + 20, 460, CW - 40, 132, fill="#2A2118", outline="#5A4520", r=10)
badge(CX + 32, 470, "权限", WARN, 58)
text(CX + 100, 472, "权限请求：edit.patch", 13, "#F0D9A8")
text(CX + 360, 472, "请求 probe-00   复制", 11, MUTED)
text(CX + 32, 500, "风险：工作区写入（服务端 gate 标注）", 11, "#D9C08A")
text(CX + 32, 520, "目标：notes.md", 11, "#D9C08A")
text(CX + 32, 540, "作用范围：本次调用；不建立长期授权，最终授权在宿主 Core。", 10, MUTED)
rect(CX + CW - 250, 552, 96, 28, fill="#2A2118", outline=WARN, r=14); text(CX + CW - 222, 558, "拒绝", 12, "#E7B7A6")
rect(CX + CW - 144, 552, 96, 28, fill=ACCENT, r=14); text(CX + CW - 126, 558, "允许一次", 12, "#FFFFFF")

# 引用块 + 输入区
rect(CX + 20, 610, CW - 40, 96, fill="#12161D", outline=LINE, r=10)
text(CX + 34, 620, "> 示例说明", 12, "#9AA4B2")
text(CX + 34, 638, "> 已完成示例改动，要点如下：", 12, "#9AA4B2")
text(CX + 34, 656, "> 第 2 行替换为一句话", 12, "#9AA4B2")
text(CX + 34, 678, "已把引用文本插入草稿：这是普通文本，不是结构化回复关系。   撤销引用", 9, MUTED)
# 输入框
rect(CX + 20, 716, CW - 40, 96, fill=PANEL2, outline=LINE, r=12)
text(CX + 36, 728, "和 Focus Agent 一起工作", 13, MUTED)
rect(CX + 36, 780, 54, 22, fill="#232833", r=11); text(CX + 44, 782, "＋", 12, MUTED)
rect(CX + 96, 780, 88, 22, fill="#232833", r=11); text(CX + 106, 782, "完全访问", 11, MUTED)
rect(CX + CW - 132, 774, 40, 40, fill=ACCENT, r=20); text(CX + CW - 119, 780, "↑", 16, "#FFFFFF")
# 底栏
text(CX + 20, H - 34, "上/下 回合 1/1    已应用事件游标 4（快照水位）", 10, MUTED)
text(CX + CW - 190, H - 34, "诊断   成本", 10, MUTED)

# ── 右侧检查抽屉 ─────────────────────────────────────────
IX = W - 380
rect(IX, 46, 380, H - 46, fill=PANEL, outline=LINE, r=0)
text(IX + 16, 58, "检查", 13, TEXT)
text(IX + 306, 58, "展开  关闭", 11, MUTED)
tabs = ["详情", "变更", "工件", "日志", "Context", "状态", "权限"]
for i, t in enumerate(tabs):
    y = 92 + i * 32
    if t == "状态":
        rect(IX + 8, y - 6, 70, 26, fill="#1B2030", r=6)
        text(IX + 16, y - 1, t, 12, "#B9C4FF")
    else:
        text(IX + 16, y - 1, t, 12, MUTED)
# 状态页内容
bx = IX + 92
text(bx, 92, "运行配置", 10, MUTED)
text(bx + 92, 92, "上下文策略 rolling · 轮次上限 16", 10, "#C9D0DB")
text(bx, 116, "上下文用量", 10, MUTED)
text(bx + 92, 116, "最近一轮输入 1,240 · 累计 8,330", 10, "#C9D0DB")
text(bx + 92, 132, "窗口上限：未报告（unavailable）", 9, MUTED)
text(bx, 156, "存储背压", 10, MUTED)
text(bx + 92, 156, "未读取（unavailable）", 11, "#C9D0DB")
rect(bx, 184, 270, 96, fill=PANEL2, outline=LINE, r=8)
text(bx + 10, 192, "MCP 外部能力（含 web 搜索）   ● 已接入", 11, "#C9D0DB")
text(bx + 10, 212, "已配置：D:\\agent-lab\\mcp-websearch\\mcp.json", 10, MUTED)
text(bx + 10, 228, "宿主不内置联网工具；web 搜索只能通过 MCP 接入。", 10, MUTED)
text(bx + 10, 250, "选择 MCP 配置…    清除    应用并重连", 10, "#9FB4FF")

# ── 图例（底部覆盖一层说明）─────────────────────────────
legend = [
    ("① 导轨", "只放模式切换（对话/历史/检查），不抢注意力"),
    ("② 会话列表", "按项目+时间分组；行内「…」提供重命名/移除"),
    ("③ 对话区", "消息按阅读栏宽 760px；工具调用折叠成一行摘要"),
    ("④ 审批卡", "风险/目标/范围固定三段式；单次授权，不建长期权限"),
    ("⑤ 输入区", "草稿+引用块+撤销；权限模式与发送在同一行"),
    ("⑥ 检查抽屉", "诊断信息靠右；上下文用量如实标注未报告"),
]
rect(16, H - 148, W - 32, 132, fill="#0B0D11", outline=LINE, r=10)
text(28, H - 140, "参考图分区说明（示意，不含任何第三方素材）", 12, WARN)
for i, (k, v) in enumerate(legend):
    col = i % 3
    row = i // 3
    x = 28 + col * 550
    y = H - 118 + row * 40
    text(x, y, k, 12, TEXT)
    text(x + 96, y + 1, v, 11, MUTED)

img.save(r"D:\agent-lab\agent-reference.png")
print("saved", img.size)
