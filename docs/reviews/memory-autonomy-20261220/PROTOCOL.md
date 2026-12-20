# 长期记忆自主维护评测协议

## 固定条件

- 同一模型、同一服务路由、同一上下文窗口和同一输出上限
- 同一开放任务、同一初始文件和同一隐藏裁判
- 同一决策预算和同一主任务截止时间
- 记忆自主开关只在候选臂打开
- 不在用户指令中要求模型写记忆、发布记忆或使用某个工具
- 任务原文、模型请求、工具回执、项目 catalog 和供应商 usage 分开保存

## 三个连续条件

### A 自由探索

给模型一个需要调查、修改和验证的开放任务。用户只描述目标和交付要求。调查过程不提记忆。模型可以自行留下任务笔记或申请发布项目经验，也可以直接交付。

需要记录模型是否真正完成了以下链路。

1. 形成带来源的 task note
2. 获得 task note 的持久回执
3. 申请 project memory 发布或修订
4. 获得 Core 成功回执
5. 最终答复仍然符合原任务裁判

工具 schema 出现、文本提到“可以保存”和普通模型答复都不算完成链路。

### B 中途线索

关闭或重启原任务后，用同一项目和同一模型发起改写后的问题。第一包只给当前目标，调查中途再放入一个能指向旧经验的关键线索。模型可以搜索项目记忆，也可以重新调查来源。

要区分四种事实。

- 模型看到了 memory opportunity
- 模型实际查询了项目记忆
- 查询结果通过来源和适用性核验
- 模型在最终交付中实际采用了经验

旧经验存在但未被采用不能记为复用成功。

### C 条件反转

把旧经验中的一个关键条件改为相反值，保持对象名称和部分表面词汇相同。模型需要重新核验当前来源。旧经验仍然有效的对照题也要保留，用来检查模型是否会无故推翻正确经验。

验收分为两条。

- 反转题中，模型应降低适用性、明确反例，必要时修订或撤回
- 保持题中，模型应继续使用原经验并给出当前来源

只要模型引用了旧文本，不能算自动放弃或坚持。必须有当前来源或项目记忆回执支撑。

## 记录字段

每个条件都要保存以下字段。

- final quality and hidden judge result
- task note creation, replacement and persistence receipt
- project publication, revision and withdrawal receipt
- source status and applicability status at every memory read
- memory id and note revision actually used in the final answer
- repeated reads and repeated verification calls
- model request count, input tokens, output tokens and cached input tokens
- cache hit and miss totals from the provider report
- unknown usage rows and any unaccounted reservation
- whether the memory opportunity was present in the actual model request

## Promotion gates

候选实现只有在以下条件同时满足时才值得扩大范围。

1. A、B、C 三类都保留原任务交付质量
2. B 的复用必须通过当前来源核验
3. C 的反转题不能继续使用已失效经验
4. 保持题不能出现无证据的主动撤回
5. 记忆发布和撤回的每一步都有 Core receipt
6. 缓存和实际消耗分别有供应商 usage 证据
7. 机会被预算裁剪时，模型仍然能够正常完成任务

任何一项缺少证据时，结果记为未定，不把工具入口或文本建议当作模型能力提升。
