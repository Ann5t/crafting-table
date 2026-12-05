# -*- coding: utf-8 -*-
"""把窗口诊断简化成能信任的三行（session / interactive / user）。"""

path = r"crates\nexus-agent\src\lib.rs"
src = open(path, encoding="utf-8").read()

start_marker = "if ($sorted.Count -eq 0) {"
start = src.index(start_marker)
end_marker = 'another window station (service or restricted token)."'
end = src.index(end_marker, start) + len(end_marker) + 2

new = '''if ($sorted.Count -eq 0) {
    # No windows visible: report only the facts we can trust.
    $sid = (Get-Process -Id $PID).SessionId
    $interactive = [System.Environment]::UserInteractive
    $user = [System.Environment]::UserName
    Write-Output ("session={0} interactive={1} user={2}" -f $sid, $interactive, $user)
    Write-Output "no windows visible: this process cannot touch the user desktop"
    Write-Output "(service account or restricted token). Run the agent in the logged-in user session."
}'''

src = src[:start] + new + src[end:]
open(path, "w", encoding="utf-8", newline="").write(src)
print("ok")
