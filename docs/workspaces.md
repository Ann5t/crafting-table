# 工作目录和终端

在聊天的「对话选项」里先选执行位置，再选该设备开放的工作目录。比如选树莓派和「光学实验」，然后发「读取 data.txt，用 Python 统计各列平均值，写到 report.md」。文件保存在树莓派的所选目录，模型回答和实际命令输出回到这段对话。点击「执行输出」可以查看执行记录和退出码。

选择支持的执行端时，工作台会为这段对话准备一个「当前对话」目录。目录在第一次使用时创建，归入项目或归档时沿用。其他目录在对应执行端登记，只同步名称和授权编号。桌面和手机都可以在对话选项里切换目录或关闭目录权限。

## Linux 中枢和树莓派

更新中枢、执行端和客户端后，在对话选项中选中枢或树莓派，即可使用自动目录。目录放在配对文件旁，例如 `node.device.conversations/<对话编号>/`。读写文本由执行端直接处理。要运行 Bash，在执行设备上安装 Bubblewrap。Debian、Ubuntu 和 Raspberry Pi OS 可以用下面的命令安装。

```sh
sudo apt install bubblewrap
```

要授予一份已有目录，可在对应设备手动登记。下面使用安装包默认的服务账户和配对文件。将名称和目录换成自己的，服务账户需要能访问该目录。

```sh
sudo -u crafting-table crafting-table-worker workspace-add \
  /var/lib/crafting-table/node.device.json '光学实验' '/srv/lab/optics'
```

安装器部署的中枢本机执行端也使用这个配对文件名。手动配对的执行端填写启动时使用的配对文件。

## Windows 执行端

Windows 客户端、执行端和中枢使用 0.3.5 候选构建。工作区中的文件按对话存放在执行电脑上，归入项目后仍使用同一份目录。

1. 打开聊天的「对话选项」，在「执行位置」选你的 Windows 电脑。工作目录选「当前对话」。目录按对话保存在这台电脑的工作台数据里，后续在同一台电脑继续对话时可以接着使用。
2. 直接在聊天里交办任务。例如「用 PowerShell 在当前目录生成 report.txt」或「用 cmd 运行当前目录里的检查脚本」。两种终端都走原生 Windows，命令在该对话的隔离目录内运行。PowerShell 中的 `Workspace:\` 指向本次命令的工作目录。
3. 浏览网页时，把网址和要做的事写在同一条消息里。浏览器会用自己的 Edge 会话，可以读页面、填写表单、点击、截图和把下载保存到当前目录。Windows 执行端需要 Edge、Node.js 20 或更新版本，以及安装包中的 Playwright 组件。
4. 操作桌面应用时，先打开目标应用，然后在聊天里交办。电脑上会弹出窗口选择，选中目标窗口后，工作台可以读取控件、点击、打字或截图。窗口需要保留在前台，授权随本轮对话结束。

已有 Windows 项目目录也可以手动登记。下面演示用 Windows 本机中枢的配对文件。使用独立的 Windows 执行端时，换成实际的配对文件。登记目录的 Bash 终端使用 WSL 2 和发行版内的 Bubblewrap。可以用执行端环境变量 `CRAFTING_TABLE_WORKSPACE_WSL` 指定发行版。[WSL 命令说明](https://learn.microsoft.com/windows/wsl/basic-commands)

```powershell
$worker = Join-Path $env:LOCALAPPDATA 'Programs\Crafting Table\crafting-table-worker.exe'
$pair = Join-Path $env:LOCALAPPDATA 'Crafting Table\center\center.device.json'
& $worker workspace-add $pair '课程项目' 'D:\项目\光学实验'
```

## 授权和执行结果

- 手动登记后，等待设备刷新再打开对话选项。设备能使用所选模型时才会出现在执行位置列表中。终端不可用时，工作目录仍支持列出文件、读取和写入文本。
- 终端单次命令最长运行 45 秒，过长的输出会注明截断。Linux 和 WSL 的 Bash 用 Bubblewrap 隔离，工作目录显示为 `/workspace`。Windows 原生终端用 AppContainer 隔离。两种终端都关闭网络访问。
- 「停止回复」会结束本轮正在运行的命令或操控。已完成的写入会保留。
- 手动登记保存在配对文件旁的 `.workspaces.json` 文件里。撤销时移除对应条目。执行端会在领取任务时重新核对授权。聊天文本与执行回执会同步，工作目录内的文件保留在执行设备。
