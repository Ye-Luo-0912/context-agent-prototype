# TB90 完整自主复测与最终审计（2026-10-14）

单次原题原裁判付费窗已收尾并审计。实际 reward：**0.0**；CTRF：{"tests": 18, "passed": 13, "failed": 5, "skipped": 0, "pending": 0, "other": 0, "start": 1791942204845, "stop": 1791942206785}，状态：present。缺失时不虚构失败数；具体测试与业务解释仍应结合原 verifier/test-stdout.txt 核对。

TaskId `bc4c8252-444d-46f3-8933-cf041036ac13`，RunId `156c4f09-f660-44e6-acf0-7a336c59851a`，trial `live-database-cutover__AXjFhjm`。模型启动329、实际转发338、工具启动605、失败工具54；完整参数额外重复141，比例0.23305785123966943。原工作集、同版本读取、会话状态、自修反馈与 TB89 对照保存在同名 JSON；单次不同轨迹不证明因果降本。

持久任务状态：{"status": "active", "completion_policy": "operator_closure_only", "terminal_commit": false, "completed_records": 0, "snapshot_sequence": 68, "event_cover_seq": 6015, "authority": {"journal_id": "7b1f0f5a-36fc-47e2-a3e0-4da7cc755577", "generation": 1, "authority_epoch": 49, "last_seq": 1886, "state_digest": "236ca62c8c196ef63c4df873f97418cb38d46e60d6537400e8a84399d7dfc0b8"}, "checkpoint": "checkpoint-1791942115706-08645f68-7d32-40b0-8bbd-91399c7bbb96.json", "decision_state": {"reported_plan_round": 322, "reported_plan_world": 219, "observation_round": 327, "last_result": {"call_id": "call_q4ITYs6tUMinUTtxzU39CCWM", "tool": "process.session", "ok": true, "failure": null, "targets": [], "observed_round": 327, "observed_world": 223, "evidence_ref": "artifact://v1/156c4f09-f660-44e6-acf0-7a336c59851a/process-session/draft/a2dd2eba-113c-4b34-b290-305e1584a6e5"}, "unapplied_edits": []}}。普通 final、Native/Host0 与业务通过、持久Task完成分别记录。snapshot缺失仍unknown；CAPTURED的may_restore/source_quiescence仍false。当前证据缺口：[]。

已核523源码、冻结ELF/plan/原40文件/7controller、352旧报告、每个完整checkpoint封套与journals SHA、私有capture全部文件、请求JSON/SHA和同Task同Run、所有逐尝试许可/未知预约及旧Docker资源保持。执行真值、续接和决策投影的真实质量证据以本窗观察为准；未把库测试或少工具当通过。所有旧未知费用不冲销、不重放；本TB90窗监督未打印或上传完整私有prompt/密文。此前独立隐私事件记录保持。详细验证范围与缺口见 JSON。

审计保存，等待app删除tb90触发后明确监督停止；不自动新预算、身份、恢复或成功循环。旧tb70至tb75七项保持PAUSED，tb76至tb89不复活。
