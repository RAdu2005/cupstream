<#
Builds the GStreamer plugins the Windows installer ships patched: the d3d11
plugin of gst-plugins-bad, from the source release of the installed
GStreamer's version, with the patches in gstreamer-patches\.

  gstreamer-patched-plugins.ps1 -Version 1.28.8 -Out gstreamer-patched

Needs Python 3, the MSVC build tools, and the installed GStreamer's
pkg-config and development files (its bin on PATH, PKG_CONFIG_PATH set).
Only the plugin is built (about two minutes); CI caches the result by
version and patches. gstreamer-bundle.ps1 -Patched puts it in the bundle.
#>
param(
  [Parameter(Mandatory)] [string]$Version,
  [Parameter(Mandatory)] [string]$Out
)
$ErrorActionPreference = 'Stop'

# Runs a native command, failing on its exit code only: Windows PowerShell
# would otherwise stop at the first line it writes to stderr.
function Invoke-Native([string]$What, [scriptblock]$Command) {
  $ErrorActionPreference = 'Continue'
  & $Command 2>&1 | ForEach-Object { "$_" }
  if ($LASTEXITCODE -ne 0) { throw "$What failed (exit $LASTEXITCODE)" }
}

# The release tarballs this script was checked with. A new GStreamer version
# needs its checksum here (from the .sha256sum next to the tarball) and the
# patches checked against it.
$sha256 = @{
  '1.28.8' = '670d888bde8242579b0d8e91f60cf337aa7be20ca7c315ebfbdd6e5a9218d104'
}
if (-not $sha256.ContainsKey($Version)) { throw "no checksum for gst-plugins-bad $Version" }

$work = Join-Path ([IO.Path]::GetTempPath()) "cupstream-gst-$Version"
Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $work | Out-Null
$tarball = Join-Path $work 'gst-plugins-bad.tar.xz'
Invoke-WebRequest "https://gstreamer.freedesktop.org/src/gst-plugins-bad/gst-plugins-bad-$Version.tar.xz" -OutFile $tarball
if ((Get-FileHash $tarball -Algorithm SHA256).Hash -ne $sha256[$Version]) { throw 'gst-plugins-bad: checksum mismatch' }
# Python's tarfile: Git's GNU tar, often first on PATH, takes C: for a
# remote host, and Windows' tar.exe can hang on .xz.
Invoke-Native 'extracting gst-plugins-bad' {
  python -c "import sys, tarfile; tarfile.open(sys.argv[1]).extractall(sys.argv[2], filter='data')" $tarball $work
}
$src = Join-Path $work "gst-plugins-bad-$Version"

foreach ($patch in Get-ChildItem (Join-Path $PSScriptRoot 'gstreamer-patches') -Filter *.patch) {
  Invoke-Native "applying $($patch.Name)" { git -C $src apply --verbose $patch.FullName }
}

Invoke-Native 'installing meson' {
  python -m venv (Join-Path $work 'venv')
  & (Join-Path $work 'venv\Scripts\python.exe') -m pip install --quiet --disable-pip-version-check meson==1.12.1 ninja==1.13.2
}

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vcvars = & $vswhere -latest -products * -find 'VC\Auxiliary\Build\vcvars64.bat' | Select-Object -First 1
if (-not $vcvars) { throw 'vcvars64.bat not found: install the MSVC build tools' }

# Everything off but the d3d11 plugin and its Windows.Graphics.Capture source.
$options = '-Dauto_features=disabled -Dd3d11=enabled -Dd3d11-wgc=enabled -Dd3d11-math=enabled ' +
  '-Dexamples=disabled -Dtests=disabled -Dintrospection=disabled -Dnls=disabled --buildtype=release'
$env:PATH = "$(Join-Path $work 'venv\Scripts');$env:PATH"
Invoke-Native 'building the d3d11 plugin' {
  cmd /c "call `"$vcvars`" >nul && meson setup `"$src\build`" `"$src`" $options && ninja -C `"$src\build`" sys/d3d11/gstd3d11.dll"
}

New-Item -ItemType Directory -Force $Out | Out-Null
Copy-Item (Join-Path $src 'build\sys\d3d11\gstd3d11.dll') $Out
Get-ChildItem $Out | ForEach-Object { "{0} ({1:N0} KB)" -f $_.Name, ($_.Length / 1KB) }
