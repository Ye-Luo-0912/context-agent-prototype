# 真实小任务：文档链接校验重构与 URL 修复

日期：2026-09-14。运行源码：`df3ff37138842ca4debc4c904c6fc2197ce6c84b`，Windows；重新执行 `cargo build -p agent-tui` 后使用正式 headless 入口。模型为本机既有配置的 DeepSeek `deepseek-flash`，Chat 协议，provider-default 缓存；本次显式选择 Dynamic Context。

## 任务与结果

用户要求运行一个有一定复杂性的真实小任务。复制当前仓库的 `scripts/doc_consistency.py` 到隔离 Git 工作区，让真实模型完成两件关联的工作：

1. 提取链接验证为 `scripts/doc_links.py::check_markdown_links(root, relative_paths, violations)`，原入口实际委托；无关检查函数保持不变。
2. 修复带查询参数的本地链接，支持百分号编码路径和 fragment；FTP/其他绝对 URI 与 `//host/path` 网络引用跳过本地文件检查，不访问网络。

固定 13 项测试在调用模型前确认 **9 passed、4 failed**。第二次尝试后 **13 passed、0 failed**，模型自行调用的 `verify.run` 和外部 pytest 复验均通过；外部独立 helper 检查另有 **4 项通过**。模型完成读取、写入、补丁、验证、查看差异和总结，非助手代写修复。

这是来源于真实生产脚本的隔离任务，不是已合入主仓库的功能。产物见 [新 helper](deliverable/scripts/doc_links.py)、[委托入口](deliverable/scripts/doc_consistency.py)、[固定测试](deliverable/tests/test_links.py)。原始脚本见 [baseline](baseline/scripts/doc_consistency.py)。

## 两次尝试，如实保留失败

| 尝试 | 单响应上限 | 实际主模型调用 | 进程耗时 | 结果 |
|---|---:|---:|---:|---|
| 初次 `model-main` | 4096 tokens | 4 | 423.56 秒 | 第 4 次返回 `finish_reason=length`，尚无文件改动；headless 最后以 timeout/exit 1 退出 |
| 调整后 `model-output8192` | 8192 tokens | 8 | 31.04 秒 | 工具验证通过，turn_completed/exit 0，外部验收通过 |

这是一次有失败后调整的任务，不能记作首轮成功。初次进程正常退出后，先确认所有起始文件哈希未变、没有新增文件，才在同一工作区启动新的进程和任务；未做 checkpoint 恢复。第二次仅提高响应上限，提示词、源码、测试和授权范围不变。没有手工修补模型产物。两次均保留 16 主模型轮、420 秒等待上限；均未触发强制进程树终止。

每次 grant 仅允许 `scripts/` 下最多 32 KiB 的写入，以及固定 Python 解释器的 `-m pytest` 前缀、最多 4 次。外部验收进一步限制实际改动只能为两个指定源文件；测试、README、pytest.ini 哈希不变，没有越界修改。原检查器除 `check_links` 外的函数 AST 不变，旧入口委托实测通过。

成功结束仍为 `task_state=awaiting_operator_review`、`task_completed=false`。模型回合完成和操作员持久关闭任务是两个不同事实，本次未冒充后者。

## 外部独立验收

[验证程序](verify_helper.py) 位于模型工作区之外，检查：嵌套百分号编码路径和查询参数、保留查询参数的缺失链接诊断、向调用者现有列表追加、不同 root 独立调用、空路径列表、缺失文档诊断。相关断言组织为 4 组，[执行结果](evidence/independent-verification.json) 全部通过。

原任务测试和结构验收见 [verification-retry.json](evidence/verification-retry.json)。沿用旧 harness 的 `nine_domain_tests` 字段名，实际内容明确为 **13 项**。该字段名不代表本次只有 9 项。

可离线复查模型产物：

```powershell
target/flash-workflow-env/Scripts/python.exe -m pytest docs/reviews/2026-09-14-live-small-task/deliverable/tests/test_links.py -q
python docs/reviews/2026-09-14-live-small-task/verify_helper.py docs/reviews/2026-09-14-live-small-task/deliverable
```

## 本轮发现的未修复问题

**headless 的非重试模型失败不会及时结束 drain，且最后被标为 timeout。** 初次真实调用已记录 `RuntimeFailureClass::ModelOutputLimit` 和供应商 usage，Runtime 的失败分支清理回合，但 `agent-tui/src/cli.rs::Drain::is_terminal` 未把 `other_failure` 纳入结束判据。

该问题已用 [本地模拟程序](reproduce_headless_failure.py) 独立复现：localhost 立即返回 `finish_reason=length` 和 usage，headless 仍等待配置的 3 秒期限，输出 timeout/exit 1；总进程时间 5.64 秒含启动与退出。见 [模拟结果](evidence/offline-headless-probe/result.json)。模拟仅用于验证停止语义，不计入真实模型任务或 usage。

本轮没有修改 Runtime 或 CLI；问题进入 NEXT_TASKS。修复必须保留失败 usage，并等待 Runtime 清理完成，不能简单在首个 Failure 事件后截断输出流而丢失随后 ModelUsed。

## 证据与边界

- [固定提示词](evidence/prompt.txt)、[初始清单](evidence/manifest.json)、[调整记录](evidence/retry-manifest.json)、[汇总](summary.json)。
- [初次结果](evidence/model-main/result.json)、[成功结果](evidence/model-output8192/result.json)；对应目录含事件、journal、授权和 stderr。
- 两次共报告主模型调用 12 次，input 103,311、output 10,722、cached input 61,056 tokens；包含失败响应的已报告 usage。两次分别 6/14 次维护，无 compaction。本轮不计算费用、不推断缓存降本。
- 证据导出时扫描既有凭据的实际字节，未发现凭据；密钥仅由启动器读取到进程环境，没有传入提示词或写入报告。
- 保存的文本统一为 UTF-8/LF 与单个末尾换行；pytest 基线输出去除行尾空格，原始 diff 以 JSON 字符串保存以保留补丁空白。运行清单中的源码/二进制哈希对应运行时原文件，保存副本的哈希另见 `files.sha256.json`。runner 增加了受约束的第二次尝试入口，初始清单与 retry 清单分别记录对应版本哈希。
- 这是一个模型、一个任务、两个尝试的样本；不证明大规模任务成功率、冷恢复成功或所有上下文策略等价。
