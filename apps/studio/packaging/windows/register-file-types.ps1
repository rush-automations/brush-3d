<#
.SYNOPSIS
  Adds Brush Studio to Explorer's "Open with" list for .glb, .ply, .obj and .brush files (current user only).

.DESCRIPTION
  Writes only under HKCU\Software\Classes, so no administrator rights are needed. It makes .brush files open in
  Brush Studio on double-click, and offers Brush Studio under "Open with" for .glb, .ply and .obj without taking
  over whatever app already opens those. Run it again after moving brush-studio.exe. Run with -Unregister to
  remove everything it added.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\register-file-types.ps1
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File .\register-file-types.ps1 -Unregister
#>
param([switch]$Unregister)

$ErrorActionPreference = "Stop"
$progId = "BrushStudio.Model"
$classes = "HKCU:\Software\Classes"
$extensions = @(".glb", ".ply", ".obj", ".brush")

if ($Unregister) {
  foreach ($ext in $extensions) {
    $key = "$classes\$ext\OpenWithProgids"
    if (Test-Path $key) { Remove-ItemProperty -Path $key -Name $progId -ErrorAction SilentlyContinue }
  }
  if ((Get-ItemProperty -Path "$classes\.brush" -Name "(default)" -ErrorAction SilentlyContinue)."(default)" -eq $progId) {
    Set-ItemProperty -Path "$classes\.brush" -Name "(default)" -Value ""
  }
  if (Test-Path "$classes\$progId") { Remove-Item -Recurse -Force "$classes\$progId" }
  if (Test-Path "$classes\Applications\brush-studio.exe") { Remove-Item -Recurse -Force "$classes\Applications\brush-studio.exe" }
  Write-Host "Brush Studio file types removed."
} else {
  $exe = Join-Path $PSScriptRoot "brush-studio.exe"
  if (-not (Test-Path $exe)) { throw "brush-studio.exe not found next to this script ($PSScriptRoot)." }
  $command = "`"$exe`" `"%1`""

  New-Item -Force -Path "$classes\$progId\shell\open\command" | Out-Null
  Set-ItemProperty -Path "$classes\$progId" -Name "(default)" -Value "Brush Studio model"
  New-Item -Force -Path "$classes\$progId\DefaultIcon" | Out-Null
  Set-ItemProperty -Path "$classes\$progId\DefaultIcon" -Name "(default)" -Value "`"$exe`",0"
  Set-ItemProperty -Path "$classes\$progId\shell\open\command" -Name "(default)" -Value $command

  New-Item -Force -Path "$classes\Applications\brush-studio.exe\shell\open\command" | Out-Null
  Set-ItemProperty -Path "$classes\Applications\brush-studio.exe" -Name "FriendlyAppName" -Value "Brush Studio"
  Set-ItemProperty -Path "$classes\Applications\brush-studio.exe\shell\open\command" -Name "(default)" -Value $command
  New-Item -Force -Path "$classes\Applications\brush-studio.exe\SupportedTypes" | Out-Null

  foreach ($ext in $extensions) {
    New-Item -Force -Path "$classes\$ext\OpenWithProgids" | Out-Null
    New-ItemProperty -Force -Path "$classes\$ext\OpenWithProgids" -Name $progId -Value "" -PropertyType String | Out-Null
    New-ItemProperty -Force -Path "$classes\Applications\brush-studio.exe\SupportedTypes" -Name $ext -Value "" -PropertyType String | Out-Null
  }
  # .brush is Brush's own format: open it in Brush Studio by default unless something else already claimed it.
  $current = (Get-ItemProperty -Path "$classes\.brush" -Name "(default)" -ErrorAction SilentlyContinue)."(default)"
  if (-not $current) { Set-ItemProperty -Path "$classes\.brush" -Name "(default)" -Value $progId }

  # Tell Explorer the associations changed.
  Add-Type -Namespace Brush -Name Shell -MemberDefinition '[DllImport("shell32.dll")] public static extern void SHChangeNotify(int e, uint f, System.IntPtr a, System.IntPtr b);'
  [Brush.Shell]::SHChangeNotify(0x08000000, 0, [System.IntPtr]::Zero, [System.IntPtr]::Zero)
  Write-Host "Brush Studio now appears under 'Open with' for $($extensions -join ', ')."
}
