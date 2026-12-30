//! Native interface strings. Only translate application-owned labels; paths,
//! profile names, command output and stable element IDs are never lookup keys.
use gpui::App;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Language {
    #[default]
    System,
    En,
    Zh,
}

fn chinese_locale(locale: &str) -> bool {
    locale
        .split(['-', '_', '.'])
        .next()
        .is_some_and(|code| code.eq_ignore_ascii_case("zh"))
}

pub(crate) fn chinese(cx: &App) -> bool {
    static SYSTEM_ZH: OnceLock<bool> = OnceLock::new();
    match cx
        .try_global::<crate::terminal::Preferences>()
        .map(|prefs| prefs.language)
    {
        None | Some(Language::En) => false,
        Some(Language::Zh) => true,
        Some(Language::System) => *SYSTEM_ZH
            .get_or_init(|| sys_locale::get_locale().is_some_and(|locale| chinese_locale(&locale))),
    }
}

/// Both translations are compile-time checked, including captured values.
macro_rules! localized {
    ($cx:expr, $en:literal, $zh:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::chinese($cx) { format!($zh $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}
pub(crate) use localized;

/// Unknown plugin IDs keep their manifest names verbatim, even if a
/// user-supplied name happens to match an application translation key.
pub(crate) fn plugin_name<'a>(cx: &App, id: &str, fallback: &'a str) -> &'a str {
    let (en, zh) = match id {
        "server-performance" => ("Server Performance", "服务器性能"),
        "docker-containers" => ("Docker Containers", "Docker 容器"),
        "kubernetes-pods" => ("Kubernetes Pods", "Kubernetes Pods"),
        "database-inspector" => ("Database Inspector", "数据库"),
        "redis-inspector" => ("Redis Inspector", "Redis"),
        "cron-scheduler" => ("Scheduled Tasks", "定时任务"),
        "systemd-services" => ("Systemd Services", "系统服务"),
        "process-explorer" => ("Process Explorer", "进程管理"),
        "system-logs" => ("System Logs", "系统日志"),
        "network-inspector" => ("Network Inspector", "网络"),
        "disk-usage" => ("Disk Usage", "磁盘用量"),
        "git-workspace" => ("Git Workspace", "Git 工作区"),
        _ => return fallback,
    };
    if chinese(cx) { zh } else { en }
}

pub(crate) fn tr(cx: &App, label: &'static str) -> &'static str {
    if !chinese(cx) {
        return label;
    }
    match label {
        "Save limit: 4 MiB per file and 96 MiB across all windows." => {
            "保存限制：每个文件 4 MiB，所有窗口共用 96 MiB。"
        }
        "SFTP folder uploads and sync" => "SFTP 文件夹上传与同步",
        "Respect .gitignore" => "遵循 .gitignore",
        "Upload Exclude Patterns" => "上传排除规则",
        "One per line, e.g. *.log or cache/. These also apply when .gitignore is off." => {
            "每行一条，例如 *.log 或 cache/。关闭 .gitignore 后仍会应用这些规则。"
        }
        "Save exclusions" => "保存排除规则",
        "Discard rule edits" => "放弃规则修改",
        "Folder rules not saved" => "文件夹规则未保存",
        "Folder rules unavailable." => "无法读取文件夹规则。",
        "Restore local files" => "恢复本地文件",
        "Encrypt local paths on this device. Restore reads files from disk, not unsaved edits." => {
            "本地路径加密保存在此设备上。恢复时从磁盘读取，不含未保存的编辑。"
        }
        "Restore SFTP tabs" => "恢复 SFTP 标签",
        "Encrypt remote paths on this device. After restoring the SSH session, choose which files to read." => {
            "远程路径加密保存在此设备上。恢复 SSH 会话后，再选择要读取的文件。"
        }
        "Read from server" => "从服务器读取",
        "Open SSH tab" => "查看 SSH 会话",
        "Return to the original SSH tab to finish connecting." => "请先在原 SSH 标签中完成连接。",
        "The original SSH session is unavailable. Open the file from Files." => {
            "原 SSH 会话不可用。请从文件管理器重新打开文件。"
        }
        "Open the remote file before moving it to a separate window." => {
            "先读取远程文件，再移动到独立窗口。"
        }
        "Reading remote file…" => "正在读取远程文件…",
        "Opening local files…" => "正在打开本地文件…",
        "This file is open in a separate window." => "此文件已在独立窗口中打开。",
        "Wait for the file to finish saving before moving it." => "文件正在保存，请稍后再移动。",
        "Return the file to the main window to check the remote save." => {
            "请将文件移回主窗口，再核对远程保存结果。"
        }
        "Settings" => "设置",
        "Appearance" => "外观",
        "Terminal" => "终端",
        "SSH defaults" => "SSH 默认值",
        "Security" => "安全",
        "Network" => "网络",
        "Files" => "文件",
        "Import preferences" => "导入偏好设置",
        "Cloud sync" => "云同步",
        "Skills" => "技能",
        "Encrypted cloud sync" => "加密云同步",
        "Servers, groups, snippets and plugin installations are encrypted on this device before upload." => {
            "服务器配置、分组、命令片段和插件安装记录会在本机加密后上传。"
        }
        "Saved credentials, trusted keys, activity, recordings and live sessions stay on this device." => {
            "已保存的凭据、受信任的密钥、活动记录、录制和运行中的会话仅保留在本机。"
        }
        "Cloud sync is unavailable." => "云同步不可用。",
        "WebDAV URL (HTTPS)" => "WebDAV 地址 (HTTPS)",
        "Keep this page open to get your pairing code." => "请留在此页，等待生成配对码。",
        "GitHub token" => "GitHub 令牌",
        "Gist ID (optional)" => "Gist ID（可选）",
        "Pairing code" => "配对码",
        "Create vault" => "创建同步库",
        "Join vault" => "加入同步库",
        "Locked" => "已锁定",
        "Unlocked" => "已解锁",
        "Use only a pairing code from a device you trust." => "请只使用来自可信设备的配对码。",
        "Never" => "尚未同步",
        "Sync now" => "立即同步",
        "Lock" => "锁定",
        "Save the pairing code privately before leaving this page. It includes the vault key and provider credentials." => {
            "配对码包含同步库密钥和服务商凭据。请在离开此页前妥善保存，切勿公开。"
        }
        "Copy pairing code" => "复制配对码",
        "Copied. Clear your clipboard after pairing." => "已复制。配对后请清空剪贴板。",
        "Portable workspace file" => "便携工作区文件",
        "Unencrypted JSON can include hostnames and commands. Import merges records. Use only trusted files." => {
            "未加密的 JSON 文件可能包含主机名和命令。导入会与本机记录合并，请只导入可信文件。"
        }
        "Import workspace file" => "导入工作区文件",
        "Export workspace file" => "导出工作区文件",
        "Joining vault…" => "正在加入同步库…",
        "Creating vault…" => "正在创建同步库…",
        "Syncing…" => "正在同步…",
        "Locking…" => "正在锁定…",
        "Waiting for a file…" => "等待选择文件…",
        "Exporting workspace…" => "正在导出工作区…",
        "Importing workspace…" => "正在导入工作区…",
        "Could not join. Check the pairing code and try again." => "加入失败，请核对配对码后重试。",
        "Could not create the vault. Check the HTTPS file URL and sign-in details." => {
            "创建同步库失败，请检查 HTTPS 文件地址和登录信息。"
        }
        "Could not create the vault. Check the Gist ID, token and network." => {
            "创建同步库失败，请检查 Gist ID、令牌和网络连接。"
        }
        "Could not lock the vault. Try again." => "锁定同步库失败，请重试。",
        "Sync failed. Check the network and provider access, then retry." => {
            "同步失败，请检查网络连接和服务商访问权限后重试。"
        }
        "Could not locate the home folder." => "找不到用户主目录。",
        "Could not open the file dialog. Try again." => "无法打开文件选择器，请重试。",
        "Export failed. Check write access and the 16 MiB size limit." => {
            "导出失败，请检查写入权限和 16 MiB 文件大小限制。"
        }
        "Import failed. The file exceeds 16 MiB." => "导入失败，文件超过 16 MiB。",
        "Import failed. Choose a VibeShell v1 workspace file." => {
            "导入失败，请选择 VibeShell v1 工作区文件。"
        }
        "Import failed. The file contains deletion records." => "导入失败，文件包含删除记录。",
        "Import failed. Check file access and choose a valid VibeShell workspace file." => {
            "导入失败，请检查读取权限并选择有效的 VibeShell 工作区文件。"
        }
        "About" => "关于",
        "Signed updates" => "签名更新",
        "Check for updates" => "检查更新",
        "Latest release" => "最新发布",
        "Not checked yet." => "尚未检查。",
        "Checking…" => "正在检查…",
        "Downloading…" => "正在下载…",
        "Verifying…" => "正在验证…",
        "Check for signed GPUI updates" => "检查 GPUI 签名更新",
        "Download and verify" => "下载并验证",
        "Show in folder" => "在文件夹中显示",
        "VibeShell GPUI is up to date." => "VibeShell GPUI 已是最新版本。",
        "Download and verify a signed update first." => "请先下载并验证签名更新。",
        "The signed updater is unavailable without a native backend." => {
            "原生后端不可用，无法检查签名更新。"
        }
        "Check for a signed update before downloading it." => "请先检查签名更新，再下载。",
        "Downloads are verified before you open them. Install manually and keep the previous version for rollback." => {
            "下载后会先验证签名。请手动安装，并保留上一版本以便回退。"
        }
        "Reset settings" => "重置设置",
        "Confirm reset" => "确认重置",
        "Reset preferences and folder rules? Servers, keys, plugins and sessions will be kept." => {
            "重置偏好设置和文件夹规则？服务器、密钥、插件和会话都会保留。"
        }
        "Changes save automatically." => "更改会自动保存。",
        "Saved" => "已保存",
        "Save to apply this route to new connections." => "保存后，新连接将使用此网络设置。",
        "Theme" => "主题",
        "Manual" => "手动选择",
        "Follow system" => "跟随系统",
        "Language" => "界面语言",
        "System language" => "系统语言",
        "Day Glass" => "日光玻璃",
        "Warm Ivory" => "暖象牙白",
        "Night Glass" => "夜色玻璃",
        "Violet Black" => "紫墨黑",
        "Cyan Black" => "青墨黑",
        "Light" => "浅色",
        "Dark" => "深色",
        "Light · selected" => "浅色 · 已选",
        "Dark · selected" => "深色 · 已选",
        "Window material" => "窗口材质",
        "Glass" => "毛玻璃",
        "Opaque" => "不透明",
        "Window material opacity" => "窗口材质不透明度",
        "Terminal background opacity" => "终端背景不透明度",
        "Choose one light and one dark theme. The system switches between them." => {
            "各选一个浅色和深色主题，随系统外观切换。"
        }
        "Native blur is unavailable on this system. Windows use an opaque fallback." => {
            "此系统不支持原生模糊，窗口将使用不透明背景。"
        }
        "Font size" => "字号",
        "Scrollback · new sessions" => "回滚行数 · 新会话",
        "Terminal font" => "终端字体",
        "Cursor" => "光标",
        "Block" => "方块",
        "Bar" => "竖线",
        "Underline" => "下划线",
        "Blink" => "闪烁",
        "Steady" => "常亮",
        "Font not installed. This computer uses a monospace fallback." => {
            "未安装所选字体，将使用系统等宽字体。"
        }
        "Font and cursor changes affect open terminals. Existing history stays intact." => {
            "字体和光标设置立即应用到已打开的终端，现有回滚记录不变。"
        }
        "New SSH connections" => "新建 SSH 连接",
        "Default username" => "默认用户名",
        "Default port" => "默认端口",
        "Connection Timeout" => "连接超时",
        "Keepalive Interval" => "心跳间隔",
        "Prefill Add server. Existing profiles and live sessions are not changed." => {
            "用于预填添加服务器表单，不影响已有配置和当前会话。"
        }
        "Discard SSH edits" => "放弃未保存的 SSH 更改",
        "Enter a port between 1 and 65535." => "请输入 1 至 65535 之间的端口号。",
        "Local files & SFTP" => "本地文件与 SFTP",
        "Dotfiles" => "隐藏文件",
        "Show hidden" => "显示隐藏文件",
        "Hide hidden" => "不显示隐藏文件",
        "Editor" => "编辑器",
        "Wrap lines" => "自动换行",
        "No wrap" => "不换行",
        "Applies to all open file panels. Wrapping only changes how lines are displayed." => {
            "适用于已打开的文件面板。自动换行只改变显示方式。"
        }
        "Settings, SSH profiles and trusted keys are stored separately from the Tauri app." => {
            "本版的设置、SSH 配置和受信任密钥与 Tauri 版分开存储。"
        }
        "SSH host keys" => "SSH 主机密钥",
        "Refresh keys" => "刷新密钥",
        "Verify keys against a trusted source. A changed key blocks the connection." => {
            "请通过可信渠道核对密钥。密钥变化时，连接会被阻止。"
        }
        "Reading trusted keys…" => "正在读取受信任的密钥…",
        "No trusted hosts yet." => "还没有受信任的主机。",
        "Keep key" => "保留密钥",
        "Confirm forget" => "确认移除",
        "Forget key" => "移除密钥",
        "Forget this key? The next connection will require verification. Open sessions stay connected." => {
            "移除此密钥？下次连接需要重新验证，现有会话不会断开。"
        }
        "Outbound proxy" => "出站代理",
        "Direct" => "直连",
        "Environment" => "使用环境变量",
        "Custom proxy" => "自定义代理",
        "Proxy URL" => "代理地址",
        "Proxy username" => "代理用户名",
        "Proxy password" => "代理密码",
        "Save route" => "保存网络设置",
        "Reload route" => "重新载入",
        "Saving the new route…" => "正在保存网络设置…",
        "Connect without a proxy. Saved proxy details stay on this device." => {
            "不通过代理连接。已保存的代理信息会保留在本机。"
        }
        "Use ALL_PROXY, HTTPS_PROXY, HTTP_PROXY and NO_PROXY from the app’s environment. This does not read OS proxy settings." => {
            "读取应用环境中的 ALL_PROXY、HTTPS_PROXY、HTTP_PROXY 和 NO_PROXY，不使用系统代理设置。"
        }
        "Use an HTTP, HTTPS, SOCKS4, SOCKS4a, SOCKS5 or SOCKS5h URL. Enter credentials separately." => {
            "支持 HTTP、HTTPS、SOCKS4、SOCKS4a、SOCKS5 和 SOCKS5h 地址。用户名和密码请单独填写。"
        }
        "Saving will remove the stored password." => "保存后将移除已存储的密码。",
        "Leave blank to keep the saved password. Changing the URL or username requires a replacement or removal." => {
            "留空以保留已保存的密码。更改地址或用户名时，需要更换或移除密码。"
        }
        "Keep password" => "保留密码",
        "Remove password" => "移除密码",
        "A failed proxy connection will not fall back to direct access. External tools such as tsh cannot enforce a proxy route." => {
            "代理连接失败时不会改用直连。tsh 等外部工具无法保证使用指定代理。"
        }
        "Import Tauri UI preferences" => "导入 Tauri 界面偏好设置",
        "Cancel preference review" => "取消预览",
        "Choose closed database…" => "选择已关闭的数据库…",
        "Review undo" => "预览撤销",
        "Restore previous preferences" => "恢复之前的设置",
        "Apply imported preferences" => "应用导入的设置",
        "Waiting for the file picker…" => "正在等待选择文件…",
        "Review the reversal of the previous import." => "确认撤销上次导入的更改。",
        "Review changes. Applying keeps one rollback for the imported options." => {
            "请核对更改。应用后可撤销本次导入。"
        }
        "Open a connection" => "打开连接",
        "Start a local terminal or connect to a server." => "启动本地终端或连接到服务器。",
        "Connect to a server or create a new session to get started." => {
            "连接到服务器或创建新会话以开始使用。"
        }
        "More actions" => "更多操作",
        "Workspace tools" => "工作区工具",
        "More actions · Right-click for workspace tools (Ctrl+Shift+U)" => {
            "更多操作 · 右键打开工作区工具 (Ctrl+Shift+U)"
        }
        "Open in new window" => "在新窗口中打开",
        "Tunnels" => "隧道",
        "Select a connected SSH tab to manage tunnels." => "请选择已连接的 SSH 标签页以管理隧道。",
        "Performance monitor" => "性能监控",
        "Close history" => "关闭历史记录",
        "Command history" => "指令历史",
        "Session plugins" => "会话插件",
        "No enabled plugins support this session." => "没有已启用且支持当前会话的插件。",
        "Open marketplace" => "打开插件市场",
        "Advanced (raw actions)" => "高级模式（原始动作）",
        "Back to dashboard" => "返回仪表盘",
        "Filesystems" => "文件系统",
        "Directory usage" => "目录用量",
        "Workspace changes" => "工作区变更",
        "Plugin Marketplace" => "插件市场",
        "Minimize" => "最小化窗口",
        "Maximize" => "最大化或还原窗口",
        "Enter fullscreen" => "进入全屏",
        "Exit fullscreen" => "退出全屏",
        "Close and return" => "关闭窗口并移回标签页",
        "Remove pane" => "移除窗格",
        "Sessions" => "会话",
        "New session" => "新建会话",
        "Local Shell" => "本地终端",
        "Default shell" => "默认 Shell",
        "Search servers and shells" => "搜索服务器和本地终端",
        "Add Server" => "添加服务器",
        "List view" => "列表视图",
        "No local shells found" => "未找到本地终端",
        "No servers yet" => "暂无服务器",
        "Remove server" => "删除服务器",
        "Local CLIs" => "本地 CLI",
        "Executable not found" => "未找到可执行文件",
        "Select workspace" => "选择工作区",
        "/path/to/project" => "/项目/路径",
        "Continue latest" => "继续最近会话",
        "Choose session" => "选择历史会话",
        "Tool default" => "工具默认",
        "Auto edit" => "自动编辑",
        "Initial prompt" => "初始提示词",
        "Optional" => "可选",
        "List" => "列表",
        "Grid" => "网格",
        "Groups" => "分组",
        "+  Add Server" => "＋ 添加服务器",
        "Add server" => "添加服务器",
        "Edit server" => "编辑服务器",
        "No saved servers. Add a server to start an SSH session." => {
            "还没有服务器。添加服务器后即可发起 SSH 连接。"
        }
        "No matching sessions." => "没有匹配的会话。",
        "Edit" => "编辑",
        "Save" => "保存",
        "Cancel" => "取消",
        "Refresh" => "刷新",
        "Previous" => "上一页",
        "Next" => "下一页",
        "Close" => "关闭",
        "Done" => "完成",
        "Apply" => "应用",
        "Delete" => "删除",
        "Copy" => "复制",
        "Open" => "打开",
        "Search" => "搜索",
        "All" => "全部",
        "Review" => "查看",
        "Start" => "开始",
        "Stop" => "停止",
        "End" => "末尾",
        "View" => "查看",
        "Back to list" => "返回列表",
        "Save changes" => "保存更改",
        "Saving…" => "正在保存…",
        "Restore your workspace?" => "恢复工作区？",
        "Restore" => "恢复",
        "Start empty" => "从空白工作区开始",
        "Close session?" => "关闭会话？",
        "Close session" => "关闭会话",
        "Detach" => "分离会话",
        "Detach to leave the shell running. Reattach in CLI & MCP before quitting VibeShell." => {
            "分离后终端会继续运行。退出 VibeShell 前可在“CLI 与 MCP”中重新接入。"
        }
        "Quit VibeShell?" => "退出 VibeShell？",
        "Quit" => "退出",
        "Save failed" => "保存失败",
        "Quit anyway" => "仍然退出",
        "Connecting…" => "正在连接…",
        "Session closed" => "会话已关闭",
        "Verify SSH host key" => "验证 SSH 主机密钥",
        "Check this fingerprint with the server owner before trusting this host." => {
            "信任此主机前，请与服务器管理员核对指纹。"
        }
        "Trust and connect" => "信任并连接",
        "Open local files" => "打开本地文件",
        "Workspace" => "工作区",
        "Open Files…" => "打开文件…",
        "Open files" => "打开文件",
        "New Session…" => "新建会话…",
        "Settings…" => "设置…",
        "Hide VibeShell" => "隐藏 VibeShell",
        "Quit VibeShell" => "退出 VibeShell",
        "The system file picker is unavailable." => "无法使用系统文件选择器。",
        "Drafts" => "草稿",
        "Open in a separate window" => "移到独立窗口",
        "Return to main window" => "返回主窗口",
        "Moving session…" => "正在移动会话…",
        "Reconnect" => "重新连接",
        "Drag a detached tab here on the same display, or use Return to main window." => {
            "将同一屏幕上的独立标签页拖到这里，或点击“返回主窗口”。"
        }
        "To return a detached tab, use Return to main window in its toolbar." => {
            "在独立窗口的工具栏中点击“返回主窗口”即可移回标签页。"
        }
        "Profiles & migration" => "档案与迁移",
        "Recover a profile" => "恢复档案",
        "Server groups" => "服务器分组",
        "Name" => "名称",
        "Host" => "主机",
        "Port" => "端口",
        "Username" => "用户名",
        "Password" => "密码",
        "Passphrase" => "密钥口令",
        "Teleport proxy" => "Teleport 代理",
        "Group" => "分组",
        "Tags" => "标签",
        "Jump host" => "跳板机",
        "Post-login command" => "登录后命令",
        "Choose key…" => "选择密钥…",
        "No file chosen" => "尚未选择文件",
        "Uses your existing tsh login." => "使用当前的 tsh 登录状态。",
        "Private key" => "私钥",
        "Paste key…" => "粘贴私钥…",
        "Pasted key" => "已粘贴私钥",
        "Change passphrase: on" => "修改口令：开",
        "Change passphrase: off" => "修改口令：关",
        "The clipboard has no text private key." => "剪贴板中没有文本私钥。",
        "Choose or paste a private key file." => "请选择或粘贴私钥文件。",
        "After login" => "登录后命令",
        "Tags (comma)" => "标签（逗号分隔）",
        "Advanced" => "高级设置",
        "Hide advanced" => "收起高级设置",
        "Manage groups" => "管理分组",
        "New group" => "新建分组",
        "Save group" => "保存分组",
        "Delete empty group" => "删除空分组",
        "Use group" => "使用此分组",
        "No group" => "不分组",
        "Group name" => "分组名称",
        "Parent group" => "上级分组",
        "Group color" => "分组颜色",
        "No server groups." => "还没有服务器分组。",
        "Back to profile" => "返回服务器配置",
        "Agent forwarding: on" => "SSH 代理转发：开",
        "Agent forwarding: off" => "SSH 代理转发：关",
        "Save server" => "保存服务器",
        "Keep server" => "保留服务器",
        "Remove server…" => "移除服务器…",
        "Remove saved server" => "移除已保存的服务器",
        "Remove this saved server?" => "移除此服务器？",
        "Removing…" => "正在移除…",
        "Import SSH file…" => "导入 SSH 文件…",
        "OpenSSH, PuTTY or Tabby · importing replaces this draft" => {
            "支持 OpenSSH、PuTTY 和 Tabby，导入会替换当前草稿"
        }
        "Choose an SSH file" => "选择 SSH 配置文件",
        "Preview one local file. No passwords, keys or commands are imported. No connections are opened." => {
            "只预览你选择的本地文件。不扫描其他配置，不导入凭据、密钥或命令，也不连接服务器。"
        }
        "Standalone config" => "独立配置文件",
        "Session file or .reg export" => "会话文件或 .reg 导出文件",
        "config.yaml · SSH profiles" => "config.yaml 中的 SSH 配置",
        "Edit a server to add credentials, or sign in once." => {
            "编辑服务器可添加凭据，也可以使用一次性登录。"
        }
        "Choose a local file up to 1 MiB with 1–512 profiles. Check the format and avoid links." => {
            "请核对文件格式，选择含 1–512 个配置、大小不超过 1 MiB 的普通本地文件，不支持链接。"
        }
        "Use a standalone OpenSSH file without Include, Match or host patterns other than Host *." => {
            "请选择独立的 OpenSSH 文件。不支持 Include、Match 或 Host * 以外的主机匹配模式。"
        }
        "Source changed or unavailable. Choose the file again." => {
            "源文件已变更或无法访问，请重新选择文件。"
        }
        "Could not save the selection. Refresh SSH and check for duplicates before trying again." => {
            "无法保存所选配置。请刷新 SSH 列表，核对是否有重复项后重试。"
        }
        "Direct SSH only. Saves name, address, user and source tag. No credentials or automatic actions." => {
            "仅支持 SSH 直连。只保存名称、地址、用户名和来源标签，不导入凭据或自动操作。"
        }
        "Change file" => "更换文件",
        "Review selection" => "核对所选配置",
        "Import selected" => "确认导入",
        "Select" => "选择",
        "Name or endpoint already used" => "名称或连接目标重复",
        "Not an SSH session" => "非 SSH 会话",
        "Invalid profile" => "配置无效",
        "Proxy or jump required" => "需要代理或跳板",
        "Import from Tauri…" => "从 Tauri 导入…",
        "Import Tauri groups…" => "导入 Tauri 分组…",
        "Import profile JSON…" => "导入配置 JSON…",
        "Export saved profile…" => "导出配置…",
        "Reading profiles…" => "正在读取配置…",
        "Credentials are encrypted and saved on this device." => "凭据将加密保存在本机。",
        "This removes its saved login, tunnel configurations and command history. Recordings and trusted host keys stay on this device. If sync is configured, the deletion will sync too." => {
            "将删除此服务器的登录凭据、隧道配置和命令历史。录制文件和受信任的主机密钥仍保留在本机。已开启同步时，删除操作也会同步。"
        }
        "A blank passphrase clears the saved one. Select a key if you change the endpoint, route or login." => {
            "口令留空会清除已保存的口令。更换主机、连接路径或登录账号时，请重新选择私钥。"
        }
        "Leave credentials blank to keep them. Changing endpoint, route or login requires new credentials." => {
            "留空以保留现有凭据。更换主机、连接路径或登录账号时，需要重新填写凭据。"
        }
        "Recordings" => "会话录制",
        "Record SSH output" => "录制 SSH 输出",
        "Start recording" | "Start Recording" => "开始录制",
        "Stop recording" | "Stop Recording" => "停止录制",
        "Local recording history" => "本机录制历史",
        "Record local output" => "录制本地终端输出",
        "Save local terminal output to an unencrypted log on this device? It may include secrets and echoed input. Hiding the panel keeps recording. Stop before closing the tab." => {
            "将本地终端输出保存为本机未加密日志？日志可能包含密钥及回显的输入内容。隐藏面板后仍会继续录制，请先停止录制再关闭标签页。"
        }
        "Back to recordings" => "返回录制列表",
        "Delete log" => "删除日志",
        "Discard log" => "丢弃日志",
        "Save SSH output to an unencrypted log on this device? It may include sensitive information. Hiding the panel keeps recording. Stop before closing the tab." => {
            "将 SSH 输出保存为本机未加密日志？其中可能包含敏感信息。隐藏面板后仍会继续录制，关闭标签页前请先停止。"
        }
        "Permanently delete the selected recording from this device?" => {
            "永久删除这台设备上的所选录制？"
        }
        "This recording was interrupted and cannot be reviewed. Permanently delete its partial log and history entry?" => {
            "录制中断，无法回看。永久删除未完成的日志及其记录？"
        }
        "Remove this saved rule for all tabs of this profile?" => {
            "删除此服务器所有标签页共用的隧道配置？"
        }
        "Local applications can access the remote service through this SSH session." => {
            "本机应用可通过此 SSH 会话访问远程服务。"
        }
        "This local SOCKS5 listener has no authentication. Other users on this computer may use it." => {
            "本机 SOCKS5 监听无需认证，其他本机用户也可能使用它。"
        }
        "This exposes a local service to the SSH server. Server policy may widen the requested loopback bind." => {
            "SSH 服务器将能访问本地服务。服务器策略可能允许回环地址以外的连接。"
        }
        "Browse exported recordings" => "查看导出的录制文件",
        "No recordings yet." => "还没有录制文件。",
        "SSH Tunnels" => "SSH 隧道",
        "Add tunnel" => "添加隧道",
        "Start tunnel" => "启动隧道",
        "Save config" => "保存配置",
        "Delete config" => "删除配置",
        "Listener address" => "监听地址",
        "Listener port" => "监听端口",
        "Destination host" => "目标主机",
        "Destination port" => "目标端口",
        "Local" => "本地",
        "Remote" => "远程",
        "Remote listener" => "远程监听",
        "Local listener" => "本地监听",
        "Local destination" => "本地目标",
        "Remote destination" => "远程目标",
        "Snippets" => "命令片段",
        "Command snippets" => "命令片段",
        "Add snippet" => "添加片段",
        "Delete snippet" => "删除片段",
        "Save snippet" => "保存片段",
        "Category" => "分类",
        "Description" => "说明",
        "Command" => "命令",
        "Snippet name" => "片段名称",
        "Insert text" => "插入文本",
        "Saved snippets" => "已保存的片段",
        "Recent commands" => "最近命令",
        "Recent commands · review before inserting. Enter is never sent." => {
            "最近命令 · 确认后只插入文本，不发送回车。"
        }
        "Loading history…" => "正在读取历史…",
        "Search snippets" => "搜索片段",
        "Search recent commands" => "搜索最近命令",
        "No matching commands for this SSH session." => "这个 SSH 会话没有匹配的命令。",
        "No matching snippets." => "没有匹配的片段。",
        "Plugins" => "插件",
        "Close plugin" => "关闭插件",
        "Close a plugin tab before opening another." => "请先关闭一个插件标签，再打开新的标签。",
        "The original SSH route changed." => "原 SSH 连接路径已变更。",
        "This plugin is missing, disabled or has changed. Open it again from Plugins." => {
            "插件不存在、已停用或已变更。请从插件列表重新打开。"
        }
        "The original terminal is unavailable. Open the plugin from a connected terminal." => {
            "原终端不可用。请从已连接的终端重新打开插件。"
        }
        "Finish connecting in the original terminal first." => "请先在原终端完成连接。",
        "Actions and monitoring are off." => "操作和监控均未启动。",
        "Show terminal" => "查看终端",
        "Choose an action" => "选择操作",
        "This plugin is already open in a separate window." => "此插件已在独立窗口中打开。",
        "Performance snapshot" => "性能快照",
        "Approval required. Review this operation carefully." => "此操作需要批准。请仔细核对。",
        "Review the action for this host." => "请核对要在此主机执行的操作。",
        "Installed" => "已安装",
        "All categories" => "全部分类",
        "Search plugins" => "搜索插件",
        "No matching plugins." => "没有匹配的插件。",
        "Enable" => "启用",
        "Disable" => "停用",
        "Enabled" => "已启用",
        "Disabled" => "已停用",
        "Import disabled" => "导入并停用",
        "Replace disabled" => "替换并停用",
        "Replace this plugin? Its permissions will be revoked. Preferences are preserved." => {
            "替换此插件？将撤销授权并保留偏好设置。"
        }
        "Imported plugins start disabled with no grants. Nothing will run." => {
            "导入后默认停用且没有授权，不会执行任何操作。"
        }
        "Grant and enable" => "授权并启用",
        "Install" => "安装",
        "Uninstall" => "卸载",
        "Preferences" => "偏好设置",
        "Save preferences" => "保存偏好设置",
        "Restore defaults" => "恢复默认值",
        "Import JSON" => "导入 JSON",
        "Export JSON" => "导出 JSON",
        "Actions" => "操作",
        "Open dashboard" => "打开仪表盘",
        "Stop monitoring" => "停止监控",
        "Read system metrics" => "读取系统性能指标",
        "Run local commands" => "执行本机命令",
        "Run SSH commands" => "执行 SSH 命令",
        "Grant the listed permissions and enable this plugin? Nothing runs on install." => {
            "授予以上权限并启用插件？安装时不会执行任何操作。"
        }
        "Remove this installation and its preferences?" => "移除此插件及其偏好设置？",
        "Confirm removal" => "确认移除",
        "Saved to this workspace." => "已保存到此工作区。",
        "Running the reviewed action…" => "正在执行已审阅的操作…",
        "Reading manifest…" => "正在读取插件清单…",
        "Raw mode" => "原始输出",
        "Show dashboard" => "显示仪表盘",
        "Default" => "默认",
        "Completed without output." => "已完成，没有输出。",
        "Output truncated. Copy output includes only the part received." => {
            "输出已截断。复制时只能获取已接收的部分。"
        }
        "Showing the first 100 rows." => "仅显示前 100 行。",
        "No rows returned." => "没有返回数据。",
        "Database profile saved locally. No connection was opened." => {
            "已在本机保存配置，未发起连接。"
        }
        "Local database profile removed." => "已移除本机数据库配置。",
        "Hostname or IP address" => "主机名或 IP 地址",
        "Password stored" => "已保存密码",
        "No password stored" => "未保存密码",
        "Paused. Review the action before reading metrics." => {
            "监控已暂停。请先审阅操作，再读取性能指标。"
        }
        "Memory" => "内存",
        "Disk" => "磁盘",
        "Rate" => "速率",
        "Total" => "累计",
        "Expand" => "展开",
        "manual" => "手动",
        "Volumes" => "卷",
        "Directories" => "目录",
        "Journal" => "日志",
        "By service" => "按服务",
        "Changes" => "变更",
        "Branches" => "分支",
        "History" => "历史",
        "By CPU" => "按 CPU",
        "By memory" => "按内存",
        "Units" => "服务单元",
        "Status" => "状态",
        "My jobs" => "我的任务",
        "Timers" => "定时器",
        "Drop-ins" => "附加配置",
        "System" => "系统",
        "Sockets" => "套接字",
        "Routes" => "路由",
        "Interfaces" => "网络接口",
        "Running" => "运行中",
        "Exited" => "已退出",
        "Stats" => "统计",
        "Images" => "镜像",
        "Networks" => "网络",
        "Contexts" => "上下文",
        "Deployments" => "部署",
        "Events" => "事件",
        "Info" => "信息",
        "Keyspace" => "键空间",
        "Keys" => "键",
        "Clients" => "客户端",
        "PG query" => "PG 查询",
        "MySQL query" => "MySQL 查询",
        "SQLite query" => "SQLite 查询",
        "Logs" => "日志",
        "Details" => "详情",
        "Read server performance" => "读取服务器性能",
        "Database profiles" => "数据库连接",
        "Console" => "控制台",
        "‹ Profiles" => "‹ 连接",
        "Test connection" => "测试连接",
        "Databases" => "数据库",
        "Data" => "数据",
        "Structure" => "结构",
        "Edit SQL" => "编辑 SQL",
        "Review SQL" => "审阅 SQL",
        "Run SQL once" => "执行一次 SQL",
        "Stop waiting" => "停止等待",
        "New database profile" => "新建数据库连接",
        "Save database profile" => "保存数据库连接",
        "Refresh profiles" => "刷新配置",
        "No saved database profiles." => "还没有数据库连接。",
        "Default database" => "默认数据库",
        "Engine" => "数据库类型",
        "Profile name" => "配置名称",
        "New password" => "新密码",
        "No password" => "无密码",
        "Replace password" => "更换密码",
        "Clear password" => "清除密码",
        "Remove profile" => "移除配置",
        "Remove…" => "移除…",
        "Cancel edit" => "取消编辑",
        "Cancel removal" => "取消移除",
        "Local files" => "本地文件",
        "Close file" => "关闭文件",
        "Confirm delete" => "确认删除",
        "Deleting…" => "正在删除…",
        "Confirm save" => "确认保存",
        "Discard" => "放弃更改",
        "Overwrite in place" => "原位覆盖",
        "Go to directory" => "前往目录",
        "Go" => "前往",
        "Folder name" => "文件夹名称",
        "Create" => "创建",
        "New name" => "新名称",
        "Confirm upload" => "确认上传",
        "Confirm download" => "确认下载",
        "Copy text" => "复制文本",
        "Back to files" => "返回文件列表",
        "Home" => "主目录",
        "Up" => "上级目录",
        "Go to…" => "前往…",
        "Path" => "路径",
        "Copy path" => "复制路径",
        "Copy current path" => "复制当前目录路径",
        "Path copied." => "已复制路径。",
        "Open a directory before copying paths." => "请先打开目录，再复制路径。",
        "New folder" => "新建文件夹",
        "Upload" => "上传",
        "Choose folder to sync" => "选择要同步的文件夹",
        "Choose folder to upload" => "选择要上传的文件夹",
        "Choose destination folder" => "选择目标文件夹",
        "Choose files" => "选择文件",
        "Upload files" => "上传文件",
        "Upload folder" => "上传文件夹",
        "Sync into folder" => "同步到文件夹",
        "Sync here" => "同步到当前目录",
        "Review updates…" => "审阅更新…",
        "Compare files" => "比较文件",
        "Replace & add" => "替换并新增",
        "Replace files" => "替换文件",
        "Add only" => "仅新增",
        "Comparing…" => "正在比较…",
        "Sync review expired. Compare again." => "同步审阅已失效。请重新比较。",
        "Download files" => "下载文件",
        "Compress .tar.gz" => "压缩为 .tar.gz",
        "Compress .zip" => "压缩为 .zip",
        "Compress" => "压缩",
        "Compressing…" => "正在压缩…",
        "Extracting…" => "正在解压…",
        "Archive name" => "压缩包名称",
        "Extract here" => "解压到当前目录",
        "Extract" => "解压",
        "Extract archives" => "解压所选压缩包",
        "Select all" => "全选",
        "Clear selection" => "取消选择",
        "Download folder" => "下载文件夹",
        "Open in tab" => "在标签页中打开",
        "Download" => "下载",
        "Rename" => "重命名",
        "Details view" => "详情视图",
        "Column view" => "列浏览视图",
        "Icon view" => "图标视图",
        "Modified" => "修改时间",
        "Click a folder to expand · Double-click a file to open" => "单击展开目录 · 双击打开文件",
        "The entry changed. Select it again." => "目录项已变化，请重新选择。",
        "View changed for this session only." => "视图已切换，仅在当前会话生效。",
        "Empty directory" => "空目录",
        "Size" => "大小",
        "Mode" => "权限",
        "Cancel transfer" => "取消传输",
        "Open a connected session to browse files." => "请先连接会话，再浏览文件。",
        "Double-click to open · Ctrl/⌘ to toggle · Shift for range" => {
            "双击打开 · Ctrl/⌘ 点选 · Shift 连选"
        }
        "No visible files. Drop a file here to upload." => "没有可见文件。把文件拖到此处即可上传。",
        "Keep draft & close" => "保留草稿并关闭",
        "Keep editing" => "继续编辑",
        "Check remote file" => "检查远程文件",
        "Confirm remote save" => "确认保存到远端",
        "Close without checking" => "不检查，直接关闭",
        "Read only · first 4 MiB" => "只读 · 前 4 MiB",
        "Read only" => "只读",
        "Confirm deletion" => "确认删除",
        "Delete draft" => "删除草稿",
        "Restore into selected tab" => "恢复到所选标签页",
        "Save a copy…" => "另存副本…",
        "Source" => "源文件",
        "Preview" => "预览",
        "Split" => "分栏",
        "Previous page" => "上一页",
        "Next page" => "下一页",
        "Fit" => "适应窗口",
        "Play" => "播放",
        "Pause" => "暂停",
        "Replay" => "重播",
        "Seek video" => "定位视频",
        "−5 s" => "退 5 秒",
        "+5 s" => "进 5 秒",
        "Mute" => "静音",
        "Unmute" => "取消静音",
        "Preparing video…" => "正在准备视频…",
        "Select this tab to view the video." => "选中此标签页播放视频。",
        "Reading video from SFTP…" => "正在通过 SFTP 读取视频…",
        "Original SSH session unavailable. Reopen the video in Files." => {
            "原 SSH 会话不可用。请从文件管理器重新打开视频。"
        }
        "Cannot play this MP4. Use H.264 video with optional AAC audio." => {
            "无法播放此 MP4。请选择 H.264 视频，音轨仅支持 AAC。"
        }
        "Video playback stalled. Close the tab and reopen the file." => {
            "视频播放超时。请关闭标签页并重新打开文件。"
        }
        "MP4 exceeds 64 MiB." => "MP4 不能超过 64 MiB。",
        "Close some files to make room for a video." => "请先关闭部分文件，为视频腾出空间。",
        "Cannot verify the complete MP4 from this SSH session. Refresh Files and try again." => {
            "无法从此 SSH 会话核验并读取完整的 MP4。请刷新文件列表后重试。"
        }
        "Coding agent" => "编码助手",
        "Detect tools" => "重新检测工具",
        "Start coding agent" => "启动编码助手",
        "Start mode" => "启动方式",
        "Access" => "权限",
        "New" => "新建",
        "Continue last" => "继续上次会话",
        "Resume…" => "选择历史会话…",
        "Read-only" => "只读",
        "Auto-edit" => "自动编辑",
        "Not found" => "未找到",
        "Choose folder" => "选择文件夹",
        "Workspace directory" => "工作目录",
        "Initial prompt (optional)" => "初始提示词（可选）",
        "Enter the prompt in the terminal after choosing a session." => {
            "选好历史会话后，请在终端中输入提示词。"
        }
        "Choose a workspace first." => "请先选择工作目录。",
        "Could not choose a folder. Enter its path instead." => "无法选择文件夹，请手动输入路径。",
        "Close a tab before starting a coding agent." => "请先关闭一个标签页，再启动编码助手。",
        "The selected tool was not found. Choose an installed tool." => {
            "未找到此工具，请选择已安装的工具。"
        }
        "Could not start the coding agent" => "无法启动编码助手",
        "Check Git status" => "查看 Git 状态",
        "Git changes" => "Git 变更",
        "Git could not read the changes" => "Git 无法读取变更",
        "Reading Git status…" => "正在读取 Git 状态…",
        "Reading diff…" => "正在读取差异…",
        "Added" => "新增",
        "Modified file" => "已修改",
        "Deleted" => "已删除",
        "Renamed" => "已重命名",
        "Conflict" => "存在冲突",
        "Untracked" => "未跟踪",
        "Staged" => "已暂存",
        "Unstaged" => "未暂存",
        "Staged + unstaged" => "部分暂存",
        "Back" => "返回",
        "Diff" => "差异",
        "No changes." => "没有变更。",
        "Diff truncated at 2 MiB." => "差异内容已截断，仅显示前 2 MiB。",
        "No text diff." => "没有文本差异。",
        "Agent review" => "智能体请求",
        "Agent · SSH output" => "智能体 · SSH 输出",
        "Stop link" => "停止共享",
        "Share once" => "仅共享一次",
        "I reviewed this text" => "我已核对以上文本",
        "Deny read" => "拒绝读取",
        "Copy CLI command" => "复制 CLI 命令",
        "Copy MCP command" => "复制 MCP 命令",
        "Enable read requests" => "允许请求读取",
        "Show this session" => "仅显示本会话",
        "Show whole profile" => "显示整个档案",
        "Latest" => "最新",
        "Older" => "更早",
        "CLI & MCP" => "CLI 与 MCP",
        "Review request" => "查看请求",
        "On for this profile" => "本档案已启用",
        "Starting…" => "正在启动…",
        "Off" => "已关闭",
        "Stop access" => "停止访问",
        "Allow once" => "允许一次",
        "Review command" => "查看命令",
        "Command awaiting approval" => "待审批的命令",
        "Expires after 60 seconds" => "60 秒后过期",
        "Deny" => "拒绝",
        "Copy command" => "复制命令",
        "Copy PowerShell command" => "复制 PowerShell 命令",
        "Copy manifest path" => "复制清单路径",
        "Connect local tools" => "连接本地工具",
        "Enable CLI & MCP" => "启用 CLI 与 MCP",
        "Live sessions" => "活跃会话",
        "No active SSH sessions in this profile." => "本档案暂无活跃的 SSH 会话。",
        "Show tab" => "显示标签页",
        "Attach" => "接入",
        "In another window" => "已在其他窗口打开",
        "Activity" => "活动记录",
        "User" => "用户",
        "Show activity" => "显示活动",
        "No recorded activity yet." => "还没有活动记录。",
        "Started" => "已开始",
        "Failed" => "失败",
        "Succeeded" => "成功",
        "Collapse" => "收起",
        "Show full text" => "展开全文",
        "Older activity" => "更早的记录",
        "Container terminals" => "容器终端",
        "Container user" => "容器用户",
        "Working directory" => "工作目录",
        "User or UID:GID (optional)" => "用户名或 UID:GID（可选）",
        "Working directory (optional)" => "工作目录（可选）",
        "Shell" => "Shell",
        "Not running" => "未运行",
        "Open terminal" => "打开终端",
        "No Docker containers found on this host." => "这台主机上没有 Docker 容器。",
        "Loading Docker containers…" => "正在读取 Docker 容器…",
        "Starting an independent container shell…" => "正在启动独立的容器终端…",
        "Uses this SSH connection. Stopped containers will not be started." => {
            "使用当前 SSH 连接，不会启动已停止的容器。"
        }
        "The SSH host disconnected. Reconnect before opening a container." => {
            "SSH 连接已断开，请重新连接后再打开容器。"
        }
        "Review this backup" => "核对备份内容",
        "Unencrypted recordings" => "未加密的录制文件",
        "Local key paths" => "本地私钥路径",
        "Logins matched by name only" => "仅按名称匹配的凭据",
        "External plugin permissions" => "外部插件权限",
        "Included" => "已包含",
        "Excluded" => "已排除",
        "Exclude" => "排除",
        "Include" => "包含",
        "Hide details" => "收起详情",
        "Review hosts & permissions" => "核对主机和权限",
        "Name-only login" => "仅按名称匹配",
        "External grant" => "外部插件权限",
        "Login command" => "登录后命令",
        "Agent forwarding" => "SSH 代理转发",
        "Trusted host" => "受信任主机",
        "Server" => "服务器",
        "Only import a backup you trust." => "请只导入来源可信的备份。",
        "Trust & create profile" => "信任并创建档案",
        "Creating a separate profile…" => "正在创建独立档案…",
        "On next launch" => "下次启动时使用",
        "Open now" => "当前使用",
        "Selected" => "已选",
        "Use next launch" => "下次启动时使用",
        "Import from VibeShell 1.2.5" => "从 VibeShell 1.2.5 导入",
        "Choose backup folder…" => "选择备份文件夹…",
        "Checking backup…" => "正在检查备份…",
        "This will close all active sessions. The layout will be saved, not running processes." => {
            "这将关闭所有活动会话。窗口布局会保留，正在运行的进程不会保留。"
        }
        "Quit using the previously saved layout? Recent layout changes will be lost." => {
            "使用上次保存的布局退出？最近的布局更改会丢失。"
        }
        "No bundled CLI command available. Use the matching GPUI CLI for this profile." => {
            "找不到随应用安装的命令行工具。请使用与当前档案匹配的 GPUI 命令行工具。"
        }
        "Use the manifest with a trusted local client. It contains a private access token. Access ends when you stop it or quit." => {
            "连接文件包含私密访问令牌，仅可提供给信任的本地客户端。停止访问或退出应用后，令牌会失效。"
        }
        "Allow programs running as your user to manage this profile’s saved servers, SSH sessions and files. MCP clients need the local access token." => {
            "允许当前系统用户运行的程序管理此档案中的服务器、SSH 会话和文件。MCP 客户端还需要本地访问令牌。"
        }
        "Only commands flagged by the guard require approval. For read-only access, use Agent review in a connected tab." => {
            "只有被安全检查标记的命令需要审批。如只需读取，请在已连接的标签页里使用“智能体请求”。"
        }
        "File exchange" => "文件交换目录",
        "No session" => "无会话",
        "The saved outbound proxy will apply to the new profile." => {
            "新档案会使用备份中的出站代理。"
        }
        "Supported terminal and appearance preferences will carry over." => {
            "将一并导入支持的终端和外观偏好。"
        }
        "Path-only logins can read private keys on this computer when connecting. If a login is also matched by name, both options are required." => {
            "按路径保存的登录项会在连接时读取本机私钥。如果还需按名称匹配，必须同时勾选两项。"
        }
        "Check the destination of every name-only login. A saved name may now refer to a different host." => {
            "请逐一核对仅按名称匹配的登录项。同一名称现在可能指向不同的主机。"
        }
        "The new profile will trust these SSH host keys and keep login commands, agent forwarding and built-in plugin permissions. Credentials will be encrypted under new keys. No connections will open." => {
            "新档案会信任这些 SSH 主机密钥，并保留登录命令、代理转发和内置插件权限。凭据会用新密钥重新加密。导入不会发起连接。"
        }
        "Pair cloud sync again and reconfigure AI credentials separately. WebView layouts, drafts, custom CSS and automatic approvals are excluded." => {
            "云同步需要重新配对，AI 凭据需单独配置。不会导入 WebView 布局、草稿、自定义 CSS 或自动审批规则。"
        }
        "Keep this window open while VibeShell checks the new database and credentials." => {
            "正在检查新的数据库和凭据，请保持此窗口打开。"
        }
        "The selected profile could not open. Choose another profile and reopen VibeShell to recover." => {
            "所选档案无法打开。请选择其他档案并重新打开 VibeShell。"
        }
        "Quit and reopen VibeShell to switch. Your open sessions and files still use the current profile." => {
            "退出再打开 VibeShell 即可切换。当前会话和文件仍使用原来的档案。"
        }
        "Switch back here at any time. Each profile keeps its own data, credentials and layout." => {
            "随时可以在这里切回。各档案的数据、凭据和布局分别保存。"
        }
        "Close the Tauri app and its daemon. Choose a private local backup folder with these two subfolders:" => {
            "关闭 Tauri 版及其后台服务，选择仅本人可读的本地备份目录。备份中应有这两个子目录："
        }
        "Desktop/    vibeshell.db and ssh_fingerprints.json, if present" => {
            "Desktop/    vibeshell.db 和 ssh_fingerprints.json（如有）"
        }
        "Project/    ssh_credentials.key and .salt, dbconn.key and .salt" => {
            "Project/    ssh_credentials.key 和 .salt、dbconn.key 和 .salt"
        }
        "Only include key pairs used by this backup. The recordings folder is optional." => {
            "只需放入此备份用到的密钥和对应的盐文件。录制目录 recordings 可选。"
        }
        "Checking remote file…" => "正在检查远程文件…",
        "Rendering…" => "正在渲染…",
        "Reduced motion · manual frames" => "已开启减少动态效果，请手动切换帧",
        "WAV waveform" => "WAV 波形",
        "Peak range across all channels. Click to inspect time. Waveform only; playback is unavailable." => {
            "显示所有声道的峰值范围。点击可查看时间。当前仅支持查看波形，无法播放。"
        }
        "Offline · links and embeds disabled" => "离线预览 · 链接和嵌入内容已禁用",
        "Live preview is limited to 256 KiB. Use Source to edit the entire document." => {
            "实时预览仅显示前 256 KiB，请切换到源码编辑完整文档。"
        }
        "Archive search unavailable." => "无法搜索压缩包。",
        "No matching entries." => "没有匹配的条目。",
        "Encrypted drafts · this device" => "本机加密草稿",
        "Working…" => "正在处理…",
        "Delete this draft permanently?" => "永久删除这份草稿？",
        "Select the unchanged original before restoring. This does not save the file or reconnect." => {
            "恢复前请选择未修改的原文件。此操作不会保存文件或重新连接。"
        }
        "Preview limited to the first 8,192 characters." => "仅预览前 8,192 个字符。",
        "SSH session closed." => "SSH 会话已关闭。",
        "No session reviews on this page." => "本页没有会话审阅记录。",
        "Dismiss" => "关闭",
        "Filter these results" => "筛选结果",
        "No terminal linked. Reopen Plugins from a connected terminal to run actions." => {
            "当前未绑定终端。请在终端连接后重新打开插件，再执行操作。"
        }
        "Filtering the first 2,000 entries received." => "仅筛选已收到的前 2,000 条。",
        "Filtering the first 2,000 entries. Copy output for the rest." => {
            "仅筛选前 2,000 条。复制输出可查看其余内容。"
        }
        "‹ Database inspector" => "‹ 数据库查看器",
        "Saved only on this device. Saving a profile never opens a connection." => {
            "配置仅保存在本机。保存不会发起连接。"
        }
        "Saving profile changes…" => "正在保存配置更改…",
        "Resize performance panel with Up or Down" => "按上、下方向键调整性能面板大小",
        "Review action" => "审阅操作",
        "Sidebar" => "侧栏",
        "‹ Catalog" => "‹ 插件目录",
        "External manifest. Only enable commands from authors you trust." => {
            "这是外部插件清单。请只启用来自可信作者的命令。"
        }
        "Plugin settings JSON" => "插件设置 JSON",
        "Preferences · JSON object, 16 KiB max. Do not enter secrets." => {
            "偏好设置为 JSON 对象，最大 16 KiB。请勿输入敏感信息。"
        }
        "Open Plugins from a compatible connected session to run actions." => {
            "请在兼容且已连接的会话中打开插件以执行操作。"
        }
        "Monitoring metrics" => "监控指标",
        "Monitor interval" => "监控间隔",
        "No disk data available" => "没有磁盘数据",
        "Showing 24 volumes. Copy output for all volumes." => {
            "仅显示 24 个卷。复制输出可查看全部卷。"
        }
        "No interface data available" => "没有网络接口数据",
        "Showing 24 interfaces. Copy output for all counters." => {
            "仅显示 24 个网络接口。复制输出可查看全部计数器。"
        }
        "Action input" => "操作参数",
        "‹ Actions" => "‹ 操作",
        "Session disconnected." => "会话已断开。",
        "Commands are recorded in activity history. Never include passwords or tokens." => {
            "命令会写入活动记录。请勿包含密码或令牌。"
        }
        "Run once" => "执行一次",
        "Start monitoring" => "开始监控",
        "Dock below terminal" => "停靠在终端下方",
        "Copy output" => "复制输出",
        "Preview limited. Copy output for the full result." => {
            "预览已截断。复制输出可查看完整结果。"
        }
        "Showing 100 rows. Copy output for the rest." => "仅显示 100 行。复制输出可查看其余结果。",
        "Saving your profile file…" => "正在保存服务器配置文件…",
        "Export a copy of the saved profile" => "导出已保存的服务器配置副本",
        "Waiting for the save dialog…" => "等待选择保存位置…",
        "Back to editor" => "返回编辑",
        "Choose new JSON file…" => "选择新 JSON 文件…",
        "Choose a closed Tauri database copy." => "选择一份已关闭的 Tauri 数据库副本。",
        "Importing groups…" => "正在导入分组…",
        "Only names, parents and colors are copied. No profiles, credentials or existing groups are changed." => {
            "仅复制名称、父组和颜色。不会改动服务器、凭据或现有分组。"
        }
        "Import reviewed groups" => "导入已核对的分组",
        "Cancel group import" => "取消导入分组",
        "Parent: exact group name or blank for top level. Color: #RRGGBB or blank for default." => {
            "父组请填写完整组名，留空表示顶层。颜色格式为 #RRGGBB，留空使用默认值。"
        }
        "Only empty groups can be deleted. Group changes are saved immediately; save the profile to change its membership." => {
            "只能删除空组。分组修改会立即保存；要更改服务器归属，请保存服务器配置。"
        }
        "Verify the destination before saving." => "保存前请核对目标地址。",
        "Direct SSH only. If this endpoint needs a proxy or jump, go back and configure it manually." => {
            "仅支持 SSH 直连。如果需要代理或跳板，请返回手动配置。"
        }
        "New credentials are encrypted locally. No connection, automatic commands, forwarding or host-key trust." => {
            "新凭据在本机加密。保存不会建立连接、自动执行命令、启用转发或信任主机密钥。"
        }
        "Save imported server" => "保存导入的服务器",
        "Private profile metadata file saved." => "服务器配置已保存为私有文件。",
        "Close export" => "关闭导出",
        "Legacy copy · read-only · original timing unavailable" => {
            "旧版副本 · 只读 · 无原始时间信息"
        }
        "Waiting for recording copy…" => "等待选择录制副本…",
        "Back to export" => "返回导出",
        "SHA-256 · whole file" => "SHA-256 · 整个文件",
        "Final screen · 100 × 36 · first 256 KiB" => "最终画面 · 100 × 36 · 前 256 KiB",
        "Choose recordings copy" => "选择录制副本",
        "No matching legacy logs." => "没有匹配的旧版日志。",
        "Review copy" => "核对副本",
        "Over 2 MiB · preview unavailable" => "超过 2 MiB，无法预览",
        "Session ended. Reopen Recordings to see the history." => {
            "会话已结束。重新打开“录制”可查看历史记录。"
        }
        "Updating recordings…" => "正在更新录制记录…",
        "Read-only · final screen of 100 × 36 replay (up to 256 KiB)" => {
            "只读 · 回放最终画面为 100 × 36（最多 256 KiB）"
        }
        "Saved as plain text. Do not include passwords or tokens." => {
            "将以明文保存。请勿包含密码或令牌。"
        }
        "Loopback IP only. Port 0 selects a free port." => {
            "仅限回环地址。端口填 0 可自动选择空闲端口。"
        }
        "Save for this server. Start manually after review." => "保存到此服务器，核对后手动启动。",
        "Closing this panel keeps tunnels open. Disconnecting this SSH session stops its tunnels." => {
            "关闭面板不会停止隧道。断开 SSH 会话会停止其隧道。"
        }
        "Session closed. Reconnect to manage tunnels." => "会话已关闭。请重新连接后再管理隧道。",
        "Save as" => "另存为",
        "Choose your closed vibeshell.db. Read-only: only supported terminal and appearance options. Does not import SSH defaults, clipboard behavior, custom CSS, plugins, accounts, credentials or commands." => {
            "请选择已关闭的 vibeshell.db。只读入支持的终端和外观选项，不导入 SSH 默认设置、剪贴板行为、自定义 CSS、插件、账户、凭据或命令。"
        }
        "Name, host and username are required." => "请填写名称、主机和用户名。",
        "Enter a password." => "请输入密码。",
        "Choose a private key file." => "请选择私钥文件。",
        "Choose a UTF-8 PEM or OpenSSH private key up to 1 MiB." => {
            "请选择 UTF-8 PEM 或 OpenSSH 私钥，大小不超过 1 MiB。"
        }
        "Enter a username of at most 128 bytes without control characters." => {
            "用户名最多 128 字节，且不能包含控制字符。"
        }
        "Save jump hosts first." => "请先保存跳板机。",
        "Skipped malformed profiles or unsupported jump routes. The original database is unchanged." => {
            "已跳过格式错误的配置或不支持的跳板路径，原数据库未更改。"
        }
        "Check the route. CLI previews can omit proxy details. Do not save if a jump is required." => {
            "请核对连接路径。命令行预览可能缺少代理信息。如果需要跳板机，请勿保存。"
        }
        "Skipped unsupported endpoints, including all jump routes. No automatic direct fallback." => {
            "已跳过不支持的目标及所有跳板路径。不会自动改用直连。"
        }
        "No supported profiles found." => "没有找到支持的配置。",
        "Finished. Choose Done to return to SSH." => "已处理完毕，选择“完成”返回 SSH。",
        "Profile JSON" => "配置 JSON",
        "Connect once" => "仅连接这一次",
        "This login is not saved. Post-login commands will not run." => {
            "本次凭据不会保存，也不会执行登录后命令。"
        }
        "This session is in another window. Return its tab or choose New session." => {
            "此会话在另一个窗口中。可将标签页移回主窗口，或选择“新建会话”。"
        }
        "Close a tab before opening another session (100 maximum)." => {
            "最多同时打开 100 个会话。请先关闭一个标签页。"
        }
        "Passphrase (optional)" => "私钥口令（可选）",
        "Select private key" => "选择私钥",
        "Could not select the private key." => "未能选择私钥。",
        "The selected session changed." => "所选会话已更改。",
        "Use another login" => "换用其他凭据",
        "Review one server at a time. No passwords, keys, trust, commands or agent forwarding are copied." => {
            "请逐一核对服务器。不会复制密码、密钥、信任记录、命令或代理转发设置。"
        }
        "Original GPUI profile" => "原始 GPUI 档案",
        "Imported profile" => "导入的档案",
        "Switch to session" => "切换到会话",
        "Open a new SSH session" => "新建 SSH 会话",
        "Could not read the selected private key." => "无法读取所选私钥。",
        "Command suggestions" => "命令补全",
        "AI prediction" => "AI 预测",
        "AI command prediction" => "AI 命令预测",
        "Base URL" => "接口地址",
        "Model" => "模型",
        "Provider" => "服务商",
        "API key" => "API 密钥",
        "Minimum characters" => "最少字符数",
        "Delay (ms)" => "延迟（毫秒）",
        "Disable and forget" => "停用并清除配置",
        "Allow until quit" => "允许使用至退出",
        "On for all terminals" => "已为所有终端启用",
        "Turn on Command suggestions under Terminal first." => "请先在「终端」里开启「命令补全」。",
        "Prediction requires a native backend." => "本地服务不可用，无法启用预测。",
        "Check the URL, model, API key and ranges." => "请检查接口地址、模型、API 密钥和数值范围。",
        "Disable to change providers. Quitting clears the key and all prediction settings." => {
            "如需更换服务商，请先停用。退出应用会清除密钥和全部预测设置。"
        }
        "All local and SSH terminals will send recognized command prefixes to this provider. No history, pasted text or argument values. Provider charges may apply." => {
            "所有本地和 SSH 终端都会将识别出的命令前缀发给该服务商，不发送历史记录、粘贴内容或参数值。服务商可能收费。"
        }
        "Use HTTPS without credentials or query parameters. HTTP requires 127.0.0.1 and no proxy." => {
            "请使用不含凭据和查询参数的 HTTPS 地址。HTTP 仅限无代理的 127.0.0.1。"
        }
        "Review AI suggestions before inserting. Tab or → inserts text; Esc dismisses it." => {
            "请先核对 AI 建议。按 Tab 或 → 插入文字，按 Esc 忽略。"
        }
        "Prediction settings are kept in memory only." => "预测设置仅保留在内存中。",
        "On" => "开启",
        "Ctrl+Space shows suggestions. Use ↑ ↓ to choose, Tab or → to insert, Esc to dismiss." => {
            "Ctrl+空格 显示建议，↑ ↓ 选择，Tab 或 → 插入，Esc 关闭。"
        }
        "Suggestion expired. Nothing was inserted." => "终端内容已变化，未插入建议。",
        _ => label,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_uses_the_locale_prefix_not_the_country() {
        for locale in ["zh", "zh-CN", "zh_Hans_CN.UTF-8", "ZH-hant"] {
            assert!(chinese_locale(locale));
        }
        for locale in ["en-CN", "", "fr", "zhx", "C.UTF-8"] {
            assert!(!chinese_locale(locale));
        }
    }
}
