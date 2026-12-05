Write-Output ("interactive=" + [System.Environment]::UserInteractive)
Write-Output ("procs=" + (Get-Process).Count)
Write-Output ("session=" + (Get-Process -Id $PID).SessionId)
Write-Output ("user=" + [System.Environment]::UserName)
Add-Type -Namespace P -Name U -MemberDefinition @"
public delegate bool EnumProc(System.IntPtr h, System.IntPtr l);
[DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, System.IntPtr l);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr h);
"@
$count = 0
$cb = [P.U+EnumProc]{
    param([System.IntPtr]$h, [System.IntPtr]$l)
    if ([P.U]::IsWindowVisible($h)) { $script:count++ }
    return $true
}
$null = [P.U]::EnumWindows($cb, [System.IntPtr]::Zero)
Write-Output ("visible_windows=" + $count)
