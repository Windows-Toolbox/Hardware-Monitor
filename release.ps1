# Makes a release of this program on GitHub; "-Check" only rehearses it (nothing is uploaded, no release key). The rules
# stand once for all programs, in the Toolbox's repo, which must lie next to this one: Toolbox\sign\release.ps1.
param([switch]$Check)
$ErrorActionPreference = 'Stop'
$rules = Join-Path (Split-Path $PSScriptRoot -Parent) 'Toolbox\sign\release.ps1'
if (-not (Test-Path $rules)) { throw "The repo of the Windows Toolbox must lie next to this one: $rules" }
& $rules -Folder $PSScriptRoot -Check:$Check
