# GPUI 替换交接 · 2026-12-30

**继续在 [草稿 PR #43](https://github.com/veithly/vibeshell/pull/43) 上工作，保留 Tauri 默认入口和可回退数据。** 用户要求 GPUI 的界面和交互与 Tauri 一致，优先顶栏，然后补齐本机可验的其余工作流。当前是开发候选，尚未批准切换。

## 1. 先核对检出和基线

- 远端来源分支 `origin/feat/gpui-desktop-migration`，目标 `dev`。原机器上的本地分支名是 `feat/gpui-replacement`，两者名称不同。新检出以 PR 的实际 head 为准。不要从旧起点 `85cebc9` 继续开发。
- 比较对象是 [Tauri v1.2.5（02ad74f）](https://github.com/veithly/vibeshell/tree/02ad74f627db1ce060e8b3fd7b825e31ffc73d15) 和最新远端 `dev`。此前本机部分源码对照用的是旧本地 `dev`（`da5f415`），不能替代最新基线。
- 在已有工作树先检查状态；若有其他改动，保留原文件，先确认所属任务。以下仅查看状态，不改变分支或启动应用：

```sh
git status -sb
git rev-parse --show-toplevel HEAD
git ls-remote --heads origin refs/heads/feat/gpui-desktop-migration refs/heads/dev
gh pr view 43 --repo veithly/vibeshell --json state,isDraft,headRefName,headRefOid,baseRefName,mergeable
```

若仍有合并冲突，先列出文件和涉及的两端行为。集成时保护 Windows IPC 监听恢复、会话归属、旧 CLI 和两份 Cargo 锁。解决冲突、变基、合并、推送或触发 CI 需要相应授权。

## 2. 第一批：修复 SQL 审阅的纯键盘路径

1. 在隔离的 800×600 GPUI 测试窗，用[控制台测试](../../gpui-desktop/src/panels/plugins/db_profiles/console/tests.rs)的合成档案及[固定协议响应](../../gpui-desktop/src/panels/plugins/db_profiles/console/tests/wire.rs)，保持连接树展开。进入 SQL，输入合成语句，按 Cmd/Ctrl+Enter **只进入审阅**。
2. 上次用真实按键事件连续 Tab、Shift+Tab 各 32 次都未到确认按钮；直接调用 `focus_next` 第 6 次可以到达。先在新检出复现，再沿用[设置页焦点处理](../../gpui-desktop/src/panels/settings/focus.rs)补审阅范围内的双向遍历与可见焦点。不能用直接设置焦点代替验收。
3. 核对 383、500 px 面板和 800×600 工作台，中英明暗。取消、双击审阅、旧按压跨审阅释放、长按键重复、失焦和切档均应发出 **0** 次查询。焦点可见后一次独立 Enter、Space 或点击只发 **1** 次。检查语句、目标和警示可读，按键不进入终端或编辑器。
4. 开发会话补正式回归并自测。由新会话在同一候选上独立复验，再进入下一批。用例入口：

```sh
cargo test --offline --locked --manifest-path gpui-desktop/Cargo.toml \
  -p vibeshell-gpui --features ui-tests --bin vibeshell-gpui -- \
  db_profiles::console::tests:: --test-threads=1
```

## 3. 已验证到哪里

本机证据来自 macOS arm64 的分项候选、GPUI 测试窗和 Metal 离屏帧；A 侧使用稳定版实际 React 组件、CSS 与合成状态。不是同一最终提交的跨平台验收。在当前提交重测受影响入口，勿相加历史测试数。

| 已覆盖的工作流 | 仍须保留的条件或差距 |
| --- | --- |
| 48 px 顶栏、三灯、工具区、菜单焦点、标签、分屏、录制、会话插件 Dock；加号和 SSH 选择器 | 字形、阴影、动效、透明材质及原生窗控仍未完全对齐 |
| 全页设置、焦点遍历、SSH 超时与保活、文件规则、录制索引、许可 | SSH 输入有 200 ms 合并；部分表单仍按需打开 |
| 单文件导入与标签查找、回环 SSH、CLI/MCP、终端补全与可选 AI 预测、隧道、录制、插件和编码助手 | AI 默认关闭，仅本次运行授权；只用固定回环和惰性工具，不接真实模型或账号 |
| 三视图、菜单、批量文件操作、归档、过滤、显式更新同步、macOS PDF/MP4 | 默认同步保留同名项；替换另行审阅。真实远端、平台与格式覆盖不完整 |
| 原生 PostgreSQL/MySQL 试连、库表列、分页、审阅和限额；双击保护 12 组通过 | 固定响应不是数据库引擎；纯键盘反例见上；发现入口未签收 |

## 4. 后续按实际用户路径推进

1. 插件市场改为独立整页，保留会话 Dock 和工作区插件页的区别。文稿页打开 SFTP 不应抢走当前文稿；工具须绑定已核对的来源会话，不能借用同名连接。
2. 同尺寸对照性能与历史侧栏、编辑器、审批、代理、网关、设置及恢复，补齐剩余行为。保留审批、隐私、锁定和失败恢复，不为像素对齐自动执行命令。U4 跨窗口换库时的旧按压修复只有开发自测；独验曾被平台检查中断，不绕过限制或记作通过。
3. 依照[工作流矩阵](README.md)、[桌面对照](desktop-ab.md)和[切换门槛](cutover.md)，在同一候选上验证 1200×800、800×600、中英、明暗。保存 A/B 原图、几何、实际命中对象、输入与操作结果。不要用 README 图、静态占位或平均像素差替代功能检查。
4. 另待隔离环境验证 AppKit、Windows 混合 DPI、Linux X11 和原生 Wayland、真实 IME、多屏与同机性能，以及[打包](packaging.md)、签名、[升级](updater.md)和[回退](rollback-rehearsal.md)。保持草稿，直至每个必要门槛均有同一候选的实测结果。

## 5. 执行与交接规则

- 主调度只负责派发、协调、收取证据和更新交接。一次一个执行会话；验收用全新独立会话。先读仓库 [AGENTS.md](../../AGENTS.md) 和 [GPUI 使用说明](../../gpui-desktop/README.md)。原机器的本地交接和截图只作补充，换机器请按仓库测试重建。
- 运行前准备新的隔离 HOME、TMPDIR、GPUI 数据目录、测试剪贴板和惰性回环。上次使用 Rust 1.100.1、完整 Xcode 27 Beta 6 和锁定的本地依赖。不要用真实档案、凭据、历史、已运行的服务或外部模型。旧的样本删除、替换、临时提交和清理许可不自动延续。不要整批执行 ignored。
- 每批报告写清：检出与目标、具体修改、实测命令和证据、未通过或未验证项、下一条可执行指令。若失败，保留最小合成反例，修复后再独验。遵守仓库的手动 CI 和发行流程，不从本次推送推定后续权限。
