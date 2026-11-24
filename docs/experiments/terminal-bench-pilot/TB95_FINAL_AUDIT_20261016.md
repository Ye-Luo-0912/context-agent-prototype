# TB95 完整自主复测与最终审计（2026-10-16）

本窗收尾类型：**FINAL_AUDITED_GRADED_FAILED**。单次原题原裁判付费窗已收尾并审计。 实际 reward：**0.0**；CTRF：{"tests": 18, "passed": 12, "failed": 6, "skipped": 0, "pending": 0, "other": 0, "start": 1792111655973, "stop": 1792111675357}，状态：present。缺失时不虚构失败数；具体测试与业务解释仍应结合本窗 verifier/test-stdout.txt 核对。Harbor取消信号不等于Runtime取消ACK、持久Task完成或业务通过。

TaskId `175aad5e-ed29-4747-9aaa-689d92aab7d3`，RunId `d2f05414-00ea-4a43-9b7c-afd535d33168`，trial `live-database-cutover__c2fGuJQ`。模型启动400、实际转发400、工具启动721、失败工具62；完整参数额外重复206，比例0.2857142857142857。原工作集、同版本读取、会话状态、自修反馈与 TB94 对照保存在同名 JSON；单次不同轨迹不证明因果降本。

持久任务状态：{"status": "active", "completion_policy": "operator_closure_only", "terminal_commit": false, "completed_records": 0, "snapshot_sequence": 77, "event_cover_seq": 7098, "authority": {"journal_id": "cd2c88cd-1831-4066-850b-cfd0f0ffcc76", "generation": 1, "authority_epoch": 36, "last_seq": 2226, "state_digest": "6d279f8cf62d726b92f28794467ceee39a6948cc32c1ef15bdd2f71f4f1699d1"}, "checkpoint": "checkpoint-1792111556433-5cbebb68-c37d-4b39-8480-bf1f8b3f8738.json", "decision_state": {"reported_plan_round": 395, "reported_plan_world": 224, "observation_round": 399, "last_result": {"call_id": "call_lLYGdtosdodhbOYQQst6V9ck", "tool": "fs.read", "ok": true, "failure": null, "targets": ["entrypoint.sh"], "observed_round": 399, "observed_world": 225, "evidence_ref": null}, "unapplied_edits": []}}。普通 final、Native/Host0 与业务通过、持久Task完成分别记录。snapshot缺失仍unknown；CAPTURED的may_restore/source_quiescence仍false。当前证据缺口：[]。

已核524源码、冻结ELF/plan/原40文件/7controller、422旧报告、每个完整checkpoint封套与journals SHA、私有capture全部文件、请求JSON/SHA和同Task同Run、所有逐尝试许可/未知预约及旧Docker资源保持。执行真值、续接和决策投影的真实质量证据以本窗观察为准；未把库测试或少工具当通过。所有旧未知费用不冲销、不重放；本TB95窗监督未打印或上传完整私有prompt/密文。此前独立隐私事件记录保持。详细验证范围与缺口见 JSON。

审计保存，等待app删除tb95触发后明确监督停止；不自动新预算、身份、恢复或成功循环。旧tb70至tb75七项保持PAUSED，tb76至tb92不复活。
