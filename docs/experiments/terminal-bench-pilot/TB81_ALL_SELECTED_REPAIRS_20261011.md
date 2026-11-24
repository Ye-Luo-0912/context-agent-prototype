# TB81所选修复实施与复测交接

状态：IMPLEMENTED_LOCAL_WITH_NATIVE_FACT_CHANNEL_GAP。用户授权“完成全部修复，然后再次执行完整测试任务”，实现此前确认的工具、搜索、正文覆盖/打包与验证观察切片；原题候选未人工修复。

- 工具表保留root/property schema description，只有叙述用途继续短化；fs.read绝对inclusive行、context精确item_id、session start/poll条件和两个ID用途进入实际请求。执行schema/Core权限不放松。
- Discovery只记录attempt，移除每user-turn8次/相同fingerprint2次拒绝与搜索op剔除。无伪缓存结果，不拿不完整fingerprint合并筛选；单次查询/输出和整个运行预算仍有界。20轮含重复搜索/跨新用户回合实际组装路径验证。
- 同SHA同文件多个窗口在原32KiB/4窗口cap内保留，改变版本全失效、Unknown待复核；foreground仅有完整当前请求覆盖时转descriptor，保留一份真实正文与原观察身份。
- 最终打包先处理可选历史/正文候选，再考虑省略当前read advice；required证据仍高于advice。高压力实际请求测试同时核tokens、required ACK与feedback。
- 可信host记录process/verify调用的观察时间窗口，Runtime在既有ExecutionState保留最多4条、prompt最多2条，带source epoch；checkpoint缺字段是unknown。Host recipe PASS仍限原recipe和basis；不据Opaque exit0推导requirement PASS，不据后续snapshot清除历史可用性失败。实际外部服务加载版本和连续时间窗覆盖无法从源文件/调用窗口自动证明，明确unknown，不能冒充已经实现应用专属部署监测或自动验收。
- Linux原生复核发现dispatcher Drop测试同步睡眠阻塞Tokio收尸：实际子进程已Z，非活进程。修正测试等待为async，继续要求/proc消失；drop/cancel/drain与Cargo环境原4失败各定向复核通过，不修改生产kill/recovery边界。

Windows库202/500/343通过（既有1+1忽略），真实组装9项及其他边界34项通过；Linuxcontracts202/Runtime502（1忽略）、真实组装9项及上述4原生定向检查通过。原Linux构建容器tool suite341过4失败、原生串行344过1失败如实保留，不宣称该初跑全绿。Python28（3跳过）、workspace all-targets与6包Clippy -D warnings通过。测试中旧断言和fixture问题及纠正记录全部保留于target/tb82-repair-20261011，不删失败记录。

源码完整差异为相对此轮snapshot的implementation.diff（不覆盖共享未提交改动）。新窗将使用518份冻结Cargo/Rust、独立Debian12 ELF、原40题/7controller/10grants、既定400决策/460转发/16M input/3276800 output/8h，显式私有完整逻辑请求日志。不会导入旧candidate/Runtime/checkpoint/DB/裁判反馈，不复活旧监督，不扩预算/自动后继。真实任务质量与长期稳定性仍由后续原裁判及完整同Task证据评估。

**启动后生产链路验收发现剩余项：** schema关键说明已保留，但进程时间窗原生事实在Core OutputAuthority的take_runtime_diagnosis/保留键清洗中丢失，尚未进入真实Native请求。局部dispatcher/Runtime单测没有覆盖此完整broker通路；不能宣称全部修复已验收。当前窗保持冻结/只读，收尾后继续已授权的受信事实通路修复与真实Native compose回归，不自动新开付费窗；原TB82仍只证明冻结版本。

详细文件与检查见[JSON](TB81_ALL_SELECTED_REPAIRS_20261011.json)。
