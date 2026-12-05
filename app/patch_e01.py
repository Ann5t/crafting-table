# -*- coding: utf-8 -*-
"""E-01：枚举到 0 个窗口时，把窗口站/桌面名字打出来——让"看不到"变成可诊断的事实。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

old = '''$null = [Nex.U]::EnumWindows($cb, [System.IntPtr]::Zero)
$sorted = $rows | Sort-Object
$sorted | Select-Object -First $Max
Write-Output ("total {0} visible windows" -f $sorted.Count)'''

new = '''$null = [Nex.U]::EnumWindows($cb, [System.IntPtr]::Zero)
$sorted = $rows | Sort-Object
$sorted | Select-Object -First $Max
Write-Output ("total {0} visible windows" -f $sorted.Count)

if ($sorted.Count -eq 0) {
    # 一个都看不到时，把"我在哪个窗口站/桌面"讲清楚：
    # 正常桌面是 WinSta0\\Default；不是的话说明进程被放到了别处，看不到用户窗口是必然的。
    Add-Type -Namespace Nex2 -Name D -MemberDefinition @"
[StructLayout(LayoutKind.Sequential)]
public struct USEROBJECTFLAGS { public int fInherit; public int fReserved; public int dwFlags; }
[DllImport("user32.dll")] public static extern System.IntPtr GetProcessWindowStation();
[DllImport("user32.dll")] public static extern System.IntPtr GetThreadDesktop(uint threadId);
[DllImport("user32.dll", CharSet=CharSet.Unicode)]
public static extern bool GetUserObjectInformationW(System.IntPtr hObj, int index, System.Text.StringBuilder buf, int len, out int needed);
"@
    $ws = [Nex2.D]::GetProcessWindowStation()
    $dt = [Nex2.D]::GetThreadDesktop([uint32][System.Diagnostics.Process]::GetCurrentProcess().Threads[0].Id)
    $wsName = New-Object System.Text.StringBuilder 256
    $dtName = New-Object System.Text.StringBuilder 256
    $need = 0
    $null = [Nex2.D]::GetUserObjectInformationW($ws, 2, $wsName, 512, [ref]$need)
    $null = [Nex2.D]::GetUserObjectInformationW($dt, 2, $dtName, 512, [ref]$need)
    $sid = (Get-Process -Id $PID).SessionId
    Write-Output ("window_station={0} desktop={1} session={2}" -f $wsName.ToString(), $dtName.ToString(), $sid)
    Write-Output "看不到窗口：正常桌面应当是 window_station=WinSta0 desktop=Default。"
    Write-Output "如果这行显示的不是它，说明这个进程跑在别的窗口站里（服务/受限令牌），读不到用户的窗口是必然的。"
}'''

assert old in src, "窗口脚本没匹配"
src = src.replace(old, new, 1)
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
