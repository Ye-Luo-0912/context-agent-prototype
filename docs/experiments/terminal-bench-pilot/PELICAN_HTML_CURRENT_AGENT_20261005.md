# 当前通用策略agent：HTML鹈鹕骑车测试（2026-10-05）

用户要求再次完成鹈鹕测试，此次要HTML。使用已更新的生产agent-tui、gpt-6-luna Responses/max，同一本地网关；新任务和工作区、模型历史压缩预算0、正常动态Context。原SVG及长流程结果保持，本片不是压缩A/B或同任务提示版本速度对照。

原始产物为10813字节单文件pelican-bike.html，内联CSS与SVG，无外部资源。agent选择静态画面，未加入动画，因而没有暂停控件。Root只复制和渲染，没有补画或编辑HTML。

| 实际指标 | 结果 |
| --- | ---: |
| Native执行墙钟 | 246.078秒（4分06秒） |
| 模型started/used、provider转发 | 8/8、8 |
| 工具started/finished | 11/11 |
| 工具失败、审批拒绝 | 0、0 |
| reported input/output/reasoning | 75823 / 12578 / 6930 |
| reported cached input | 0 |
| 模型历史压缩 | 0 |
| Native exit | 0、turn_completed、checkpoint_saved |

工具轨迹：capability发现、fs.list、fs.write、fs.read、git.status、search.grep、process能力inspect/load、获准Python绝对路径检查、目录确认、final。Python实际解析HTML、检查内联SVG/viewBox/外部资源与两车轮实例；没有把git.status视为此非编程任务的必要操作。完成态来自正常final而非轮数上限强制停止。

独立Edge headless隔离浏览器实际打开文件：1280px桌面和390px手机均无横向溢出，无pageerror/console error，无外部资源请求。截图已实际查看，鹈鹕、长喙/喉囊、翅膀、蹼足与自行车/辐条可辨认；这不是正式艺术质量评分。HTML检查前后SHA相同。

首typed Task 7cf0edb4-0da7-4dde-880e-dce356959e6a，session_end同Task且awaiting_operator_review、task_completed=false。8本地尝试全部200/response.completed，关闭后active0、新未知预约0；不冒称供应商账单或CPAH内部尝试完全覆盖。原实验与未知预约不恢复清账，不自动续付费。

- [可直接打开的HTML](../pelican-html-current-agent-20261005/pelican-bike.html)
- [桌面预览](../pelican-html-current-agent-20261005/preview.png)、[手机预览](../pelican-html-current-agent-20261005/mobile.png)
- [提示词](../pelican-html-current-agent-20261005/prompt.txt)、[完整结构化记录](../pelican-html-current-agent-20261005/result.json)
- [原始事件、账本、状态、控制器与渲染检查](../../../target/pelican-html-current-agent-20261005)

![模型原HTML的浏览器截图](../pelican-html-current-agent-20261005/preview.png)
