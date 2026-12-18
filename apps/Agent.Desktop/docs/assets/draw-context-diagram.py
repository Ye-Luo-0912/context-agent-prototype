"""上下文交互图：输入 -> 引擎物化 -> 生命周期迁移 -> 维护/压缩 -> 模型。按本仓库后端绘制。"""
from PIL import Image, ImageDraw, ImageFont
W,H=1400,820
BG="#0F1115"; P="#15181E"; P2="#1B1F27"; L="#262B35"; T="#E6E9EF"; M="#8A93A3"
A="#9CE7C5"; Wc="#E0A33E"; OK="#4EA675"
F="C:/Windows/Fonts/msyh.ttc"
img=Image.new("RGB",(W,H),BG); d=ImageDraw.Draw(img)
def f(s):
    try: return ImageFont.truetype(F,s,index=0)
    except Exception: return ImageFont.load_default()
def box(x,y,w,h,title,lines,color=A):
    d.rounded_rectangle([x,y,x+w,y+h],radius=10,fill=P,outline=L,width=1)
    d.rounded_rectangle([x,y,x+w,y+h],radius=10,outline=color,width=1)
    d.text((x+12,y+10),title,font=f(14),fill=color)
    for i,t in enumerate(lines):
        d.text((x+12,y+34+i*18),t,font=f(11),fill=M)
def arrow(x1,y1,x2,y2,label=""):
    d.line([x1,y1,x2,y2],fill="#4A5464",width=2)
    d.polygon([(x2,y2),(x2-7,y2-4),(x2-7,y2+4)],fill="#4A5464")
    if label: d.text(((x1+x2)//2-24,(y1+y2)//2-16),label,font=f(10),fill=M)

d.text((24,18),"上下文交互图（按本仓库后端）",font=f(20),fill=T)
d.text((24,46),"输入 -> ContextEngine 物化 -> 生命周期迁移 -> 维护/压缩 -> 模型请求",font=f(11),fill=M)

box(24,90,240,120,"1. 用户输入 / 工具结果",["UserMessageAccepted","AfterTool 触发维护"])
box(300,90,250,120,"2. ContextEngine.materialize",["按 budget_tokens 选材","产出 ContextPrepared"])
box(586,90,250,120,"3. 生命周期迁移",["promote / cool","archive / tombstone"])
box(872,90,240,120,"4. 维护 pass",["trigger + report","compactions[]（有界）"])
box(1148,90,220,120,"5. 模型请求",["只用选中的项","压缩后的摘要"])

arrow(264,150,300,150)
arrow(550,150,586,150)
arrow(836,150,872,150)
arrow(1112,150,1148,150)

box(24,260,470,190,"ContextMaintenanceReport（一次 pass 的账）",[
 "promoted / cooled / archived / tombstoned",
 "compactions[]：reason + source_items + tokens",
 "deferred_folds>0 → 预算用尽，剩余推迟",
 "compaction_budget_exhausted → 本 pass 预算耗尽",
 "transitions_truncated / compactions_truncated → 已省略行数"],Wc)
box(524,260,420,190,"usage_identity（每条压缩自带）",[
 "observed  实测（可为 0，0 是事实）",
 "estimated 运行时估算",
 "unknown   调用失败，成本不可知",
 "unknown 不参与合计（不许当 0）"],OK)
box(964,260,404,190,"UI 展示规则（本设计）",[
 "显示 trigger，不画百分比进度条",
 "每条压缩：原因 + 项数 + 折算 + 身份",
 "推迟与预算耗尽分开显示",
 "截断要写“已省略 N 行”"],A)

box(24,486,660,150,"事件线（客户端已可收到）",[
 "context_prepared  → 物化诊断（选中项/估算 token）",
 "context_compacted → 一次压缩（reason/tokens/identity/cache）",
 "context_maintained→ 审计（trigger + report，压缩之后发一次）"])
box(700,486,668,150,"缺口（记录，未擅自改）",[
 "WorkRunConfig 有维护预算三项，但没有“车道是否启用”布尔",
 "当前用 maintenance_timeout_secs 是否存在做代理判断",
 "需补字段才能精确显示“维护车道未启用”"],Wc)

d.text((24,H-28),"说明：字段名与 crates/agent-contracts 一致；本图为设计稿，不含第三方素材。",font=f(10),fill=M)
img.save(r"D:\agent-lab\context-interaction-diagram.png")
print("saved",img.size)
