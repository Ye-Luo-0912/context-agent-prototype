"""压缩与维护面板草图（按本仓库后端设计，非任何产品截图）。"""
from PIL import Image, ImageDraw, ImageFont

W, H = 1360, 900
BG = "#0F1115"; PANEL = "#15181E"; PANEL2 = "#1B1F27"; LINE = "#262B35"
TEXT = "#E6E9EF"; MUTED = "#8A93A3"; ACCENT = "#9CE7C5"; WARN = "#E0A33E"; OK = "#4EA675"; BAD = "#D98C8C"
FONT = "C:/Windows/Fonts/msyh.ttc"

img = Image.new("RGB", (W, H), BG)
d = ImageDraw.Draw(img)
def f(sz):
    try: return ImageFont.truetype(FONT, sz, index=0)
    except Exception: return ImageFont.load_default()
def rect(x,y,w,h,fill=None,outline=None,r=10,width=1):
    d.rounded_rectangle([x,y,x+w,y+h],radius=r,fill=fill,outline=outline,width=width)
def text(x,y,s,size=13,color=TEXT):
    d.text((x,y),s,font=f(size),fill=color)
def pill(x,y,s,color,size=11,pad=9):
    tw=d.textlength(s,font=f(size)); w=int(tw+pad*2)
    rect(x,y,w,22,fill="#1E232C",outline=color,r=11)
    text(x+pad,y+4,s,size,color); return w

text(24,18,"压缩与维护",20)
text(24,46,"按本仓库后端：维护通道 + 有界 compaction pass + 生命周期迁移（不是“上下文 80% 自动压缩”）",11,MUTED)
pill(W-300,20,"维护车道：已启用 · 30s","#4EA675",11)

# pass 卡
rect(24,86,W-48,120,fill=PANEL,outline=LINE)
text(40,98,"本次维护 pass",12,MUTED)
pill(150,94,"工具后 after_tool",ACCENT,11)
text(300,98,"第 7 轮",11,MUTED)
text(370,98,"trigger 决定“为什么现在维护”",10,MUTED)
counts=[("晋升 3",OK),("冷却 5","#8A93A3"),("归档 2","#8A93A3"),("语义终结 1",WARN)]
x=40
for s,c in counts:
    w=pill(x,126,s,c,12); x+=w+8
text(40,160,"转移记录已省略 12 行（有界报告）",10,MUTED)
text(40,178,"diagnostics: active 24 · cooling 9 · 估算 6,180 token",10,MUTED)

# compaction 列表
text(24,222,"压缩条目（compactions[]）",12,MUTED)
rows=[
 ("滚动折叠",ACCENT,"12 项 → 1 条摘要 · 1,240 → 180 token","实测","缓存读 900"),
 ("episode 轮换","#8FA0FF","8 项 → 1 条摘要 · 860 → 120 token","估算","缓存读 —"),
 ("任务完成",WARN,"5 项 → 1 条摘要 · 420 → 90 token","未知","缓存读 —"),
]
y=248
for reason,color,body,identity,cache in rows:
    rect(24,y,W-48,72,fill=PANEL2,outline=LINE)
    w=pill(40,y+10,reason,color,11)
    text(40+w+12,y+12,body,12,TEXT)
    idcolor = OK if identity=="实测" else (WARN if identity=="估算" else BAD)
    pill(W-300,y+10,identity,idcolor,11)
    text(W-190,y+14,cache,10,MUTED)
    text(40,y+40,"悬停：attempts 2 · retries 1 · cache write 0 / miss 1,240",10,MUTED)
    y+=84

# 状态行
rect(24,y+4,W-48,64,fill="#241E16",outline=WARN)
text(40,y+16,"预算用尽，剩余 6 项推迟到下次维护",13,"#F0D9A8")
text(40,y+38,"deferred_folds=6 · compaction_budget_exhausted=true（两个事实分开显示）",10,"#D9C08A")

# 空态对照
rect(24,y+86,W-48,96,fill=PANEL,outline=LINE)
text(40,y+98,"空态（维护车道未启用时）",11,MUTED)
text(40,y+120,"维护车道未启用：压缩不会发生（不是 0 次）",12,"#C9D0DB")
text(40,y+142,"判定需要“车道是否启用”的事实；当前契约用 maintenance_timeout_secs 是否存在代理，已标注为代理判断",10,MUTED)

text(24,H-28,"草图说明：本图为按仓库后端字段绘制的设计稿，不含任何第三方素材；字段名与后端类型一一对应。",10,MUTED)
img.save(r"D:\agent-lab\compaction-panel-sketch.png")
print("saved", img.size)
