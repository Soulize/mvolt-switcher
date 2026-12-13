# mVolt+ Profile Switcher

面向 Windows x64 的 mVolt+ 自动 Profile 切换器，使用 Rust、Win32 原生 GUI 和 WMI 进程事件订阅。

[下载最新版本](https://github.com/Soulize/mvolt-switcher/releases/latest)

## 使用方法

1. 在 mVolt+ 中保存游戏及日常使用的 Profile，例如 BF6、MHWilds 和 Default。需要完整恢复调校参数时，保存为 Full snapshot。
2. 将 mvolt-profile-switcher.exe 放在长期使用的目录，启动程序并选择 mVolt+.exe 路径。程序自动读取对应 GPU / VBIOS 的已保存 Profile，从 Default Profile 下拉框选择日常配置；单 GPU 用户可以将 GPU ID 留空。
3. 输入应用 EXE 文件名或通过浏览选择完整路径，从应用专用 Profile 下拉框选择已保存的配置，点击添加。支持修改、删除和调整顺序。
4. 点击「保存配置」。如果对应应用正在运行，立即检查并应用相应 Profile；所有绑定应用退出时恢复 Default。
5. 点击「设置 / 更新自启动」，将当前用户的登录任务注册到 Windows 任务计划程序。登录后自动以最高权限运行，并隐藏到系统托盘。移动 EXE 后再次点击该按钮更新任务，点击「取消自启动」删除任务。
6. 关闭窗口或点击「隐藏到托盘」，监控继续工作。点击托盘图标可恢复窗口，右键可暂停、恢复、重新应用或退出程序。

| EXE 绑定示例 | Profile 名称示例 |
| --- | --- |
| bf6.exe | BF6 |
| MonsterHunterWilds.exe | MHWilds |
| Default Profile | Default |

使用任务管理器中的实际游戏进程文件名。如果多个应用同时运行，列表顶部的活动规则优先。应用专用配置和 Default 可以映射到同一个 Profile。暂停状态会随配置持久化，暂停与退出均保留最后生效的 GPU 设置。

## 实现

- 自动读取当前 GPU / VBIOS 的 Profile 文件，支持普通安装和 portable.txt 便携模式。Default 和应用专用 Profile 均使用可编辑下拉框。打开下拉框时重新读取文件，点击「刷新 Profile」重新识别 GPU；保留已有配置和手动输入，无后台 Profile 轮询。
- Win32 原生窗口、系统托盘和阻塞消息循环。每个 Windows 会话只运行一个实例，重复手动启动时恢复窗口。
- WMI 进程启动及退出事件，限定当前 Windows 会话；仅匹配绑定的 EXE 名称才触发检查。正常情况下每 30 秒补充进程状态校验，WMI 不可用时每秒检查一次，并自动重连。
- 合并重复事件，串行执行 Profile 应用；目标不变时避免重复调校。应用前检查目标是否已经生效，应用后通过 mVolt+ --status 的 active_profile 校验。CLI 或校验失败时间隔 8 秒重试一次。命令超时 30 秒。
- 睡眠或休眠恢复后重新应用目标 Profile；暂停时不进行调校。
- 自启动采用当前用户 SID 的独立计划任务，登录后延迟 5 秒执行 --tray，支持电池供电及长时间运行。计划任务操作在独立线程执行。
- 配置保存于 %LOCALAPPDATA%\mVoltProfileSwitcher\config.json，采用原子替换，保存后即时生效。

## mVolt+ 配合

Profile 字段使用 mVolt+ 中显示的名称。程序通过只读 --status 确认 VBIOS 与 adapter_id，只读取对应的 Profile 文件；在后台串行处理 GPU 查询和应用命令。新增、删除或重命名 Profile 后，再打开下拉框即可更新。mVolt+ 按 GPU 与 VBIOS 保存 Profile；默认使用 NVIDIA 适配器 0，多 GPU 用户可通过 mVolt+.exe --list-gpus 获取 adapter_id 并填入 GPU ID。建议关闭 mVolt+ 自身的登录时 Profile 应用，避免两个程序同时调校。mVolt+ 软件风扇曲线需要持续控制进程，不能通过单次 CLI 应用。普通 Profile 保留未启用的控制项，Full snapshot 恢复已保存的控制项。

参考：[mVolt+ 官方 CLI 与 Profile 文档](https://github.com/b00nz/mVolt/blob/main/docs/guide.md)。

## 构建

Windows x64，Rust stable MSVC 工具链，Visual Studio Build Tools C++ 工作负载：

    cargo build --release --target x86_64-pc-windows-msvc

可执行文件：target\x86_64-pc-windows-msvc\release\mvolt-profile-switcher.exe。

Release 使用 LTO、单 codegen unit 和符号裁剪，并嵌入管理员权限 UAC manifest。GitHub Actions 在 Windows 上构建 Release EXE，上传 artifact；main 分支上的新版本自动发布到 GitHub Releases。
