param([string]$Compiler)

$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    if (!$Compiler) {
        $Compiler = @(
            (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
            "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
            "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
        ) | Where-Object { $_ -and (Test-Path -LiteralPath $_ -PathType Leaf) } | Select-Object -First 1
    }
    if (!$Compiler) { throw 'Install Inno Setup 6 or specify -Compiler.' }
    $triple = (rustc -vV | Select-String '^host: (.+)$').Matches.Groups[1].Value
    if ($triple -notin @('x86_64-pc-windows-gnullvm', 'x86_64-pc-windows-msvc')) {
        throw "Expected a Windows x64 MSVC or GNU LLVM toolchain, got $triple."
    }
    $meta = cargo metadata --no-deps --locked --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot read Cargo metadata.' }
    $version = ($meta.packages | Where-Object name -eq 'rtools').version
    cargo build --release --locked --target $triple
    if ($LASTEXITCODE -ne 0) { throw 'Cargo build failed.' }
    $dist = New-Item -ItemType Directory -Force -Path (Join-Path $meta.target_directory 'dist')
    Copy-Item -LiteralPath (Join-Path $meta.target_directory "$triple\release\rtools.exe") -Destination $dist.FullName -Force
    & $Compiler /Q "/DAppVersion=$version" "/DDistDir=$($dist.FullName)" "$PSScriptRoot\rtools.iss"
    if ($LASTEXITCODE -ne 0) { throw 'Installer compilation failed.' }
    Get-FileHash -Algorithm SHA256 -LiteralPath "$dist\rtools.exe", "$dist\rtools-$version-x64-setup.exe"
} finally {
    Pop-Location
}
