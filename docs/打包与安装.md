# 打包

一次产出两套可执行文件：

| 目录 | 内容 | 给谁 |
|---|---|---|
| `dist/win-x64/` | `nexusd.exe` `nexus-agentd.exe` | Windows 本机 |
| `dist/linux-arm64/` | `nexus-agentd` | 树莓派 / Jetson |

## 打

```powershell
.\app\dist.ps1
```

Windows 版直接在本机编；arm64 版在 WSL 里用 `aarch64-linux-gnu-gcc` 交叉编，
不需要在树莓派上装 Rust。

WSL 需要一次性准备：

```bash
sudo apt-get install -y gcc-aarch64-linux-gnu
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
~/.cargo/bin/rustup target add aarch64-unknown-linux-gnu
```

## 装

Windows：

```powershell
.\dist\win-x64\nexusd.exe 8081
# 打印 http://127.0.0.1:8081/?token=...
```

树莓派：

```bash
scp dist/linux-arm64/nexus-agentd app/install.sh pi@<板子>:/tmp/
ssh pi@<板子> 'sudo bash /tmp/install.sh <hub地址>:<端口> <配对码>'
systemctl status nexus-agent
```

## 产物大小

```
nexusd.exe        7.4 MB   守护进程 + 内嵌前端
nexus-agentd.exe  1.0 MB   纯执行节点
nexus-agentd(arm) 1.6 MB
```

前端（HTML/CSS/JS）是编进二进制里的，所以随身只带一个文件就够。
