# Start lagom.exe, wait, then check that it still runs and shows a responding main window.
# Writes the desktop as <Out>\<Name>.png and the process output as <Out>\<Name>.stderr.txt and
# .stdout.txt, also when the check fails. .github/workflows/windows-start.yml runs it.
# Usage: scripts\windows-start.ps1 -Exe <lagom.exe> -Name <label> -Out <dir>
#        [-Environment @{ LAGOM_DEMO = '1' }] [-Seconds 30]
#Requires -Version 7.4
param(
    [Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Name, [Parameter(Mandatory)][string]$Out,
    [hashtable]$Environment = @{}, [int]$Seconds = 30
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Out | Out-Null
$stderr = Join-Path $Out "$Name.stderr.txt"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace Lagom -Name Win32 -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)]
public static extern int GetClassName(IntPtr window, System.Text.StringBuilder name, int size);
'@

$process = Start-Process $Exe -PassThru -Environment $Environment -RedirectStandardError $stderr -RedirectStandardOutput (Join-Path $Out "$Name.stdout.txt")
try {
    # Without an open handle a finished process reports no exit code.
    $null = $process.Handle
    $process.WaitForExit($Seconds * 1000) | Out-Null
    $process.Refresh()

    $screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bitmap = [System.Drawing.Bitmap]::new($screen.Width, $screen.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
    $bitmap.Save((Join-Path $Out "$Name.png"))

    $title = ''
    $class = [System.Text.StringBuilder]::new(256)
    if (-not $process.HasExited) {
        $title = $process.MainWindowTitle
        $null = [Lagom.Win32]::GetClassName($process.MainWindowHandle, $class, $class.Capacity)
    }
    # GPUI's window class. Its "Failed to launch" message box is a responding window with a title too.
    $problem = if ($process.HasExited) { "exited with code $($process.ExitCode)" }
        elseif ($process.MainWindowHandle -eq 0) { 'has no main window' }
        elseif ("$class" -ne 'Zed::Window') { "shows '$title' (window class $class), not its main window" }
        elseif (-not $process.Responding) { 'does not respond' }
        elseif (-not $title) { 'has a main window without a title' }
} finally {
    if (-not $process.HasExited) {
        $process.Kill()
        $process.WaitForExit()
    }
    Get-Content $stderr
}
if ($problem) { throw "${Name}: lagom $problem after $Seconds s" }
"${Name}: lagom runs, window '$title' responds"
