# TB285 系统策略启动文件与会话恢复核验

默认策略来自随宿主打包的 Markdown，要求根据当前证据采取下一项可验证的动作。验证程序未能启动时，模型应记录观察到的原因，并继续能够独立推进的授权工作。[默认策略](../../crates/agent-contracts/src/default-agent-policy.md)

`agent-session` 通过操作员设置的 `system_policy_file` 指定补充 Markdown，`agent-host` 通过 `--system-policy-file` 指定。文件需位于工作区和状态目录之外。宿主校验文件，读取一次并追加到内置规则。编译默认策略、操作者补充规则和每轮任务状态通过现有 Core/Runtime 组装出实际请求。启动记录含生效文本摘要。[启动说明](../AGENT_RUNTIME_SESSION.md#启动时加载工作规则) · [加载实现](../../crates/agent-compose/src/system_policy.rs)

## 核验

- Ubuntu `cargo test --locked --offline -j 6 -p agent-contracts -p agent-compose --lib --no-fail-fast -- --test-threads=4` 通过 292 项及 71 项。覆盖超长和无效文本、越界路径、符号链接及同一进程稳定读取。
- `cargo build --locked --offline -j 6 -p agent-tui -p agent-host --bin agent-session --bin agent-host` 通过。两个原生宿主向本机 HTTP 测试端点发送的系统提示词与启动摘要一致。运行期间编辑操作员文件，同进程继续使用原文，下次启动检测到新摘要。动态任务状态为 `user`。工作区内的策略文件在发送请求前被拒绝。
- 命名会话的已结算用量恢复、较早未知用量保留，以及各提示词布局的任务角色定向测试通过。相关 crate 通过 `cargo clippy --locked --offline -j 6 -p agent-compose -p agent-tui -p agent-host --lib --bins -- -D warnings`。

## 原断点

新版 `agent-session` 重开 `history-endurance-02`，识别到原 Task `31f87ef7-23c7-4e44-911c-89a1dc214a98`，保留已用的 69 次决策及原始截止时间。Runtime 报告 `can_continue=false`、`recovery_required` 和 `earlier_usage_unknown`。Magpie 的本地应用日志中没有与六个未知操作精确对应的用量回执。此次核验的新增模型请求为零。

本地证据位于 `C:/Users/Ye_Luo/.cache/codex-tb284-long-session` 的 `startup-policy-proof.json` 和 `resume-policy-result.json`。
