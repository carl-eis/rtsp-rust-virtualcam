<#
.SYNOPSIS
    Fails unless an .exe has the app icon embedded (the icon group the app's build.rs adds).

.EXAMPLE
    ./tools/ci/check-icon.ps1 target/release/rtspcam.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Path
)

$ErrorActionPreference = 'Stop'
$file = (Resolve-Path $Path).Path

Add-Type -Namespace RtspCam -Name Resources -MemberDefinition @'
[DllImport("kernel32.dll", EntryPoint = "LoadLibraryExW", SetLastError = true, CharSet = CharSet.Unicode)]
public static extern IntPtr LoadLibraryEx(string name, IntPtr file, uint flags);
[DllImport("kernel32.dll", EntryPoint = "FindResourceW", SetLastError = true)]
public static extern IntPtr FindResource(IntPtr module, IntPtr name, IntPtr type);
[DllImport("kernel32.dll", SetLastError = true)]
public static extern uint SizeofResource(IntPtr module, IntPtr resource);
[DllImport("kernel32.dll")]
public static extern bool FreeLibrary(IntPtr module);
'@

# LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE: only the resources are read.
$module = [RtspCam.Resources]::LoadLibraryEx($file, [IntPtr]::Zero, 0x22)
if ($module -eq [IntPtr]::Zero) { throw "could not open $file" }
try {
    # RT_GROUP_ICON (14), resource 1: what build.rs embeds from assets/icon.ico.
    $icon = [RtspCam.Resources]::FindResource($module, [IntPtr]1, [IntPtr]14)
    if ($icon -eq [IntPtr]::Zero) { throw "$file has no embedded icon" }
    $pictures = ([RtspCam.Resources]::SizeofResource($module, $icon) - 6) / 14
    Write-Host "$file has its icon embedded ($pictures sizes)."
}
finally {
    [void][RtspCam.Resources]::FreeLibrary($module)
}
