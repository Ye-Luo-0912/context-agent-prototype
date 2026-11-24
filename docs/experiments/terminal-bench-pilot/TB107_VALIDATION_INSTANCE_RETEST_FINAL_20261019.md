# TB107 终态审计：target外存储启动失败，供应商0

状态：AUDITED_ZERO_SUPPLIER_STARTUP_FAILED。用户要求的完整付费复测尚未完成。identity `tb107-autonomous-e2e-validation-instance-20261019`；本次没有模型轨迹、原裁判成绩或新业务质量结论。

## 失败与费用证据

Windows Task Scheduler / systemd普通用户宿主正常准入，双角色网络已预留。Harbor构造 CachedOriginalDockerEnvironment 时被 `original task root is not a fresh isolated trial` 拒绝；selector内部仍写死原题路径父目录名target，本次prepare/host/worker/waiter迁移未覆盖这处适配器边界。尚未启动候选或Runtime Task，也未执行原裁判。Harbor exit1；host/windows exit0表示托管收尾，不代表成功。

完整provider-attempt-ledger哈希链仅opened/closed两条，admission_closed=true、attempt_count_complete=true、usage_complete=true、ledger_error=null。attempts_admitted/settled均0，receipt closed、active_calls_after_close=0、attempts=[]；输入/输出已用和预留全0，无本窗unknown。未发生付费模型调用，不将0调用当作重复减少。原reward/18项均缺失，Task未创建，不能填成reward0或业务完成。

原agent网络保留且已只读检查Containers={}；本窗verifier空网络已由既有runner释放。systemd inactive/dead/Result=success与host终态已核，未重启、重放或删除旧资源。

## 锁与证据范围

准入固定原模型gpt-6-luna/responses/max、原提示/权限/重试及400模型决策、460转发、16,000,000输入token、3,276,800输出token、agent28,800秒和host32,400秒。原题同官方commit `452bf305c6daa62fc59061d22133a7cbc7c1572e`、任务树 `5821e6e3b25686e6460eaa46faa350ae7ec9dd19`，40文件逐SHA保持；原镜像锁在准入核过，原裁判未运行。

本次700源码/脚本在准入前核验；696份首ZIP及4份seed Cargo.lock补充ZIP的700条原冻结字节、9份冻结控制器与ELF终态重核完整。ELF SHA `e322b6a7e0d0a81dad5d65b092c1cdb0f9470e69851b5ab3453e6eeb953c0446`。host退出后针对遗漏边界进行了存储修复，当前工作树有3个文件与该窗准入锁不同，逐项记录在post-terminal-storage-repair-manifest.json；没有覆盖旧ZIP/plan/冻结控制器，也未让失败身份重放。

所有本次账本、receipt、raw console、网络/host准入和退出、原题副本/控制器、冻结ZIP/ELF及本报告基础审计，都从启动起位于experiment-evidence下：运行根 `experiment-evidence/tb107-autonomous-e2e-validation-instance-20261019/`，准备/审计根 `experiment-evidence/tb107-retest-preparation-20261019/`，Windows根 `experiment-evidence/windows-host-cd610b563a647288b33fa340/`。不依赖target或target软链接。

旧target档案缺失仍是独立缺口；旧报告逐SHA保持。旧TB95四笔、TB97一笔、TB100十笔unknown和.NET意外live实际调用/token/账单unknown继续保留，不冲销/重放。官方原题重新材料化不等于旧付费原件恢复。

## 存储修复与验证

最初路径/host迁移的Windows59项（9跳过）、Linux59项通过，真实Windows/WSL独立宿主生命周期1项通过，但没有覆盖非target路径的环境适配器构造，不能把它们称完整端到端准入成功。

失败后增加显式original_evidence_root，精确核对实际原题所在trial store；未显式指定时仍要求原target路径，原角色/session/源哈希/镜像/资源检查保留。新增agent/verifier双角色的非target精确根接受、缺参/错根拒绝回归。Windows60项通过（9跳过）、Linux60项全过；未改Rust、业务提示或预算。此修复未在新付费窗口运行，不能宣称本次完整复测已成功。

最新TB107监督指令限定仅读该身份，并禁止重启/重放/另开窗口；据此本轮完成失败审计后删除监督并停止，不创建后继。没有新的重复率或真正完成结论。
