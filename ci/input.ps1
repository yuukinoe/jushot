# Mouse, keyboard and screenshots for ci/smoke.sh on Windows.
param([string]$Action, [string]$A, [int]$B, [int]$C, [int]$D)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace Win -Name Native -MemberDefinition @"
[DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint x, uint y, uint data, System.UIntPtr extra);
"@
[Win.Native]::SetProcessDPIAware() | Out-Null
switch ($Action) {
    "key" { [System.Windows.Forms.SendKeys]::SendWait($(if ($A -eq "enter") { "{ENTER}" } else { "{ESC}" })) }
    "screen" {
        $bounds = [System.Windows.Forms.SystemInformation]::VirtualScreen
        $image = New-Object System.Drawing.Bitmap $bounds.Width, $bounds.Height
        [System.Drawing.Graphics]::FromImage($image).CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
        $image.Save($A)
    }
    "drag" {
        $x = [int]$A
        [Win.Native]::SetCursorPos($x, $B) | Out-Null; Start-Sleep -Milliseconds 200
        [Win.Native]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
        foreach ($step in 1..10) {
            [Win.Native]::SetCursorPos($x + ($C - $x) * $step / 10, $B + ($D - $B) * $step / 10) | Out-Null
            Start-Sleep -Milliseconds 40
        }
        [Win.Native]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
    }
}
