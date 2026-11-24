# TB115 失效10808代理环境清理

2026-10-19，用户授权彻底移除HTTP_PROXY/HTTPS_PROXY=10808残留，仓库正常工作后再进行一次完整复测。已清理本轮拥有的执行进程及新子进程中的HTTP_PROXY、HTTPS_PROXY、ALL_PROXY旧值；用户/系统注册表原本均没有这些10808变量，未删除无关设置。**当前已运行的Codex父进程仍保留启动时环境，需要正常退出重开一次才能清掉它的内存副本。** 本轮工作和独立测试使用显式干净子进程，不等待父进程重启。

## 查找与清理范围

检查Windows用户/系统Environment、命令处理器AutoRun、已存在PowerShell/bash/zsh启动脚本、仓库当前配置及脚本。未发现持续写入10808的活动源；Codex持久配置无10808，global-state的命中只是本聊天历史，未修改历史或缓存。用户InternetSettings为现用7890，WinHTTP为direct；均保留。WSL登录环境为7890、启动文件未见10808；未修改WSL、代理节点或API中转服务。

旧值存在于当前长时间运行的Codex调用链的进程环境。Windows环境变量由子进程继承，子进程删除不回写父进程；本轮清理程序不做远程进程注入或强制关闭应用。已向系统广播Environment刷新，让支持该消息的新进程环境刷新。所有后续准备/启动通过clean_proxy_context.py先仅删除指向loopback:10808的proxy变量，再以argv启动子命令；7890或其他有效代理值不删除。父进程内存残留这一限制不隐瞒，也不把“当前shell清掉”当作所有已运行程序都已更新。

## 验证

新的Windows子进程四种代理变量中10808为0（实际无proxy环境变量）；新的WSL子进程HTTP/HTTPS为7890，10808为0。保持NO_PROXY和系统7890设置。对本机8317的无推理GET /v1/models HTTP200，原gpt-6-luna可用；没有调用模型生成接口或额外付费smoke。清理后Windows定向provider --lib195通过、真实agent-tui transport_checkpoint2通过；700源码与TB113交付锁匹配，不重跑全仓CI，不以连接检查或免费测试证明任务质量。

准备新身份tb116-autonomous-e2e-proxy-clean-20261019，继续原题、原裁判、本次专用relay→本机8317的反向API中转层和现有7890出站；用户已澄清两层含义。未切换eval.env远端入口、未新建或导出凭据。保持原模型/提示/权限/400决策460转发16M输入3276800输出8小时及v5重试策略。使用与700源匹配的同一ELF，源码0改动；重新核40原题、镜像、真实Harbor双构造、原ABI、配置及旧账本/hash锁。所有证据在experiment-evidence，不写回target。

10808并不在旧付费harness专用relay到8317的直连socket路径；此前gateway上游EOF原因仍未隔离。因此清理残留不等于已经解决外部断流。新窗只作为本次用户授权的一次复测，运行中只读监督，不注入反馈、不改配置或追加窗口；终态分开报告原成绩、实际交付、持久Task与重复率，保留所有旧unknown，不退预留、不重放。

初次清理子命令包装器对WSL的--参数解析失败发生在prepare调用前，供应商0，已改为保留完整argv；没有重放任何已准入身份。清理证据/日志在experiment-evidence/tb115-proxy-residue-cleanup-20261019；权限、算法和生产源均未改动。
