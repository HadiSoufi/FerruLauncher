# Builds the ZIP to publish, target\package\ferrulauncher-<version>-windows-x64.zip, holding
# ferrulauncher.exe, Everything3_x64.dll and both licences.
#
# Compilers write the paths of the source files they compile into the exe. The
# dependencies are compiled from copies under target, not from the cargo folder in the
# user's profile, so those paths do not hold the user's name. The C runtime is linked in,
# so the exe runs on a PC without the Visual C++ runtime.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\package.ps1

$ErrorActionPreference = 'Stop'
$project = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $project
$package = Join-Path $project 'target\package'
$dependencies = Join-Path $package 'dependencies'
$build = Join-Path $package 'build'

$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages[0].version

cargo vendor --locked $dependencies | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Host 'Copying the dependencies failed.'; exit 1 }

$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked --jobs -4 --target-dir $build `
    --config "source.crates-io.replace-with='copies'" `
    --config "source.copies.directory='$($dependencies -replace '\\', '/')'"
if ($LASTEXITCODE -ne 0) { Write-Host 'The build failed.'; exit 1 }

$exe = Join-Path $build 'release\ferrulauncher.exe'
$bytes = [System.IO.File]::ReadAllBytes($exe)
foreach ($encoding in [System.Text.Encoding]::GetEncoding(28591), [System.Text.Encoding]::Unicode) {
    foreach ($start in 0, 1) {
        $text = $encoding.GetString($bytes, $start, $bytes.Length - $start)
        if ($text.IndexOf("\Users\$env:USERNAME", [StringComparison]::OrdinalIgnoreCase) -ge 0) {
            Write-Host "The exe holds paths under the profile folder of $env:USERNAME."
            exit 1
        }
    }
}

$contents = Join-Path $package 'FerruLauncher'
if (Test-Path $contents) { Remove-Item -Recurse -Force $contents }
New-Item -ItemType Directory $contents | Out-Null
Copy-Item $exe, 'vendor\everything-sdk3\Everything3_x64.dll' $contents
Copy-Item 'LICENSE' (Join-Path $contents 'License.txt')
Copy-Item 'vendor\everything-sdk3\LICENSE' (Join-Path $contents 'Everything SDK license.txt')

$zip = Join-Path $package "ferrulauncher-$version-windows-x64.zip"
Compress-Archive -Path $contents -DestinationPath $zip -Force
Write-Host "Packaged: $zip"
