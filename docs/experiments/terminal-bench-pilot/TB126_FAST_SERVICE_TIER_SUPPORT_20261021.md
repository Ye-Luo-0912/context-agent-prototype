# TB126：Agent Fast 档位接线及验证

用户明确“1.5倍速API”并要求仓库Agent支持。已新增显式 `OPENAI_SERVICE_TIER`，本次8317/Codex选择 `priority`；Responses和Chat请求均发送，不改模型、提示词、token/轮次/重试预算。不设置或使用 `provider_default` 时不发送字段，保持原profile digest/默认wire；错误枚举在启动前拒绝，上游拒绝不会静默去掉档位。显式档位纳入profile digest/banner；公共诊断分开记录requested与reported档位，未知不推断。实验plan、Harbor环境、ELF能力门和relay准入同值锁定，错误/缺失tier在转发前拒绝。

开启方式：在既有密钥与入口环境下执行 `$env:OPENAI_SERVICE_TIER = "priority"`，随后启动Agent。通用OpenAI Fast也支持 `fast`；本仓实验入口在fresh prepare阶段接受 `--service-tier priority`，运行中不能切换。恢复默认用 `Remove-Item Env:OPENAI_SERVICE_TIER`。本轮不修改共享8317、中转账号或代理。

官方说明：[Fast mode](https://developers.openai.com/api/docs/guides/fast-mode)。实际8317单次小流式验证请求带priority、HTTP200 completed、预期函数调用、工具执行0，输入388/输出28，unknown0，relay不重试；不是完整原题或速度对照。回包tier为default，保持原值。CLIProxyAPI [维护者说明](https://github.com/router-for-me/CLIProxyAPI/issues/6460)指出Codex回包default/auto不能据此判断Fast未开启；[v8.0.34 Responses转换源码](https://github.com/router-for-me/CLIProxyAPI/blob/v8.0.34/internal/translator/codex/openai/responses/codex_openai-responses_request.go)保留priority。仓库到8317的wire已验证；本机二进制内部最终出网tier未独立抓取，额外只读usage接口404，无新增推理。不声称观察到1.5倍速、特定价格、发票用量或真实上游调度优先级。

免费验证：Windows Python207通过+15跳过/222、Linux222/222；provider-openai201/201、agent-compose56/56双平台；Linux两crate全targets Clippy与格式通过。两个最终ELF network=none场景验证priority下同Native自动quota等待/精确body重试、原后台PID继续，以及owned host取消ack/实际退出/drains/捕获；均真实供应商0。不是全仓CI，合成quota不当真实供应商恢复。初次fixture、默认元数据兼容、最小install替身和诊断结构体调用方检查失败均保留，修复后通过，没有跳过失败验收。

705源码/ZIP与新ELF在 `experiment-evidence/tb126-retest-preparation-20261021`。请求验证独立账本在 `experiment-evidence/tb126-fast-mode-one-forward-20261021`。原题业务、旧成绩、历史unknown/冻结证据与target清理缺口保持。本次用户另外授权的新完整原题原裁判窗使用TB127独立身份/原预算，只增加Fast显式档位并启用既有暂停恢复；不会重放旧身份或新发多窗预算。
