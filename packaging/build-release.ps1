param(
    [switch]$SelfSign,
    [switch]$NewCert,
    [string]$CertPfx = "",
    [string]$CertPassword = "",
    [string]$Publisher = "CN=DeviceBattery",
    [string]$TargetDir = ""
)

$ErrorActionPreference = "Stop"

$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$DistDir = Join-Path $Root "dist"
$StagingRoot = Join-Path $DistDir "staging"
$ZipStaging = Join-Path $StagingRoot "zip"
$MsixStaging = Join-Path $StagingRoot "msix"

function Invoke-CargoBuildExe {
    param(
        [string[]]$CargoArgs,
        [string]$PackageName
    )
    $Lines = & cargo build @CargoArgs --message-format=json
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build failed for $PackageName"
    }
    $ExePath = $null
    foreach ($Line in $Lines) {
        if (-not $Line.StartsWith("{")) { continue }
        $Msg = $Line | ConvertFrom-Json
        if ($Msg.reason -eq "compiler-artifact" -and $Msg.executable -and $Msg.target.name -eq $PackageName) {
            $ExePath = $Msg.executable
        }
    }
    if (-not $ExePath -or -not (Test-Path $ExePath)) {
        throw "Could not resolve built executable for $PackageName"
    }
    return $ExePath
}

# Read workspace version from root Cargo.toml
$CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
} else {
    throw "Could not parse workspace version from Cargo.toml"
}
$MsixVersion = "$Version.0"
Write-Host "==> Building device-battery v$Version release packages..."

# Ensure assets exist
if (-not (Test-Path (Join-Path $Root "assets\app.ico")) -or
    -not (Test-Path (Join-Path $Root "packaging\msix\Assets\Square150x150Logo.png"))) {
    Write-Host "==> Generating app.ico and MSIX PNG assets..."
    python (Join-Path $Root "packaging\generate_assets.py")
}

# Build main release binary
$MainBuildArgs = @("--release", "-p", "device-battery")
if ($TargetDir) {
    $MainBuildArgs += @("--target-dir", $TargetDir)
}
Push-Location $Root
try {
    $MainExe = Invoke-CargoBuildExe -CargoArgs $MainBuildArgs -PackageName "device-battery"
} finally {
    Pop-Location
}
Write-Host "    Main exe: $MainExe"

# Clean output directories
if (Test-Path $StagingRoot) { Remove-Item $StagingRoot -Recurse -Force }
New-Item -ItemType Directory -Force -Path $DistDir, $ZipStaging, $MsixStaging | Out-Null

# 1. Portable ZIP
Write-Host "==> Packaging portable ZIP..."
Copy-Item $MainExe (Join-Path $ZipStaging "device-battery.exe") -Force
if (Test-Path (Join-Path $Root "README.md")) {
    Copy-Item (Join-Path $Root "README.md") (Join-Path $ZipStaging "README.md") -Force
}
if (Test-Path (Join-Path $Root "LICENSE")) {
    Copy-Item (Join-Path $Root "LICENSE") (Join-Path $ZipStaging "LICENSE") -Force
}
$ZipOut = Join-Path $DistDir "device-battery-v$Version-x64-portable.zip"
if (Test-Path $ZipOut) { Remove-Item $ZipOut -Force }
Compress-Archive -Path (Join-Path $ZipStaging "*") -DestinationPath $ZipOut -CompressionLevel Optimal

# 2. Standalone Setup EXE (native Rust installer embedding release device-battery.exe)
Write-Host "==> Building standalone setup.exe..."
$env:DEVICE_BATTERY_PAYLOAD = $MainExe
$env:DEVICE_BATTERY_VERSION = $Version
$SetupBuildArgs = @("--release")
if ($TargetDir) {
    $SetupBuildArgs += @("--target-dir", $TargetDir)
}
Push-Location (Join-Path $Root "packaging\setup")
try {
    $SetupBuilt = Invoke-CargoBuildExe -CargoArgs $SetupBuildArgs -PackageName "device-battery-setup"
} finally {
    Pop-Location
    Remove-Item Env:\DEVICE_BATTERY_PAYLOAD -ErrorAction SilentlyContinue
    Remove-Item Env:\DEVICE_BATTERY_VERSION -ErrorAction SilentlyContinue
}
$SetupOut = Join-Path $DistDir "device-battery-v$Version-x64-setup.exe"
Copy-Item $SetupBuilt $SetupOut -Force

# 3. MSIX Package via Windows SDK makeappx.exe
Write-Host "==> Packaging MSIX..."
$MakeAppx = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Filter "makeappx.exe" -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '\\x64\\' } |
    Sort-Object FullName |
    Select-Object -Last 1 -ExpandProperty FullName
$SignTool = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin" -Filter "signtool.exe" -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '\\x64\\' } |
    Sort-Object FullName |
    Select-Object -Last 1 -ExpandProperty FullName

if (-not $MakeAppx) {
    throw "Windows SDK makeappx.exe (x64) not found."
}

Copy-Item $MainExe (Join-Path $MsixStaging "device-battery.exe") -Force
Copy-Item (Join-Path $Root "packaging\msix\Assets") (Join-Path $MsixStaging "Assets") -Recurse -Force
$Manifest = Get-Content (Join-Path $Root "packaging\msix\AppxManifest.xml") -Raw
$Manifest = $Manifest -creplace '(?<=<Identity[^>]*\s)Publisher="[^"]+"', "Publisher=`"$Publisher`""
$Manifest = $Manifest -creplace '(?<=<Identity[^>]*\s)Version="[^"]+"', "Version=`"$MsixVersion`""
$ManifestPath = Join-Path $MsixStaging "AppxManifest.xml"
[System.IO.File]::WriteAllText($ManifestPath, $Manifest, (New-Object System.Text.UTF8Encoding($false)))

$MsixOut = Join-Path $DistDir "device-battery-v$Version-x64.msix"
if (Test-Path $MsixOut) { Remove-Item $MsixOut -Force }
& $MakeAppx pack /d $MsixStaging /p $MsixOut /o | Out-Host
if ($LASTEXITCODE -ne 0) { throw "makeappx.exe failed" }

# Optional MSIX signing
if ($SelfSign -and -not $CertPfx) {
    if (-not $SignTool) { throw "signtool.exe not found for -SelfSign" }
    $LocalCertDir = Join-Path $Root ".local-cert"
    New-Item -ItemType Directory -Force -Path $LocalCertDir | Out-Null
    $DefaultPfx = Join-Path $LocalCertDir "device-battery-dev-selfsigned.pfx"
    $DefaultCer = Join-Path $LocalCertDir "device-battery-dev-selfsigned.cer"
    $LegacyPfx = Join-Path $DistDir "device-battery-dev-selfsigned.pfx"
    $UsePwd = if ($CertPassword) { $CertPassword } else { "device-battery-dev" }
    $SecurePwd = ConvertTo-SecureString -String $UsePwd -Force -AsPlainText

    if (-not $NewCert -and -not (Test-Path $DefaultPfx) -and (Test-Path $LegacyPfx)) {
        Write-Host "==> Migrating existing dev certificate from dist/ to .local-cert/..."
        Move-Item $LegacyPfx $DefaultPfx -Force
    }

    if ($NewCert -or -not (Test-Path $DefaultPfx)) {
        Write-Host "==> Creating local dev self-signed certificate in .local-cert/ (not added to Trusted Root)..."
        $Cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature `
            -FriendlyName "DeviceBattery Dev Code Signing" -CertStoreLocation "Cert:\CurrentUser\My" `
            -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
        Export-PfxCertificate -Cert $Cert -FilePath $DefaultPfx -Password $SecurePwd | Out-Null
        Export-Certificate -Cert $Cert -FilePath $DefaultCer | Out-Null
        Write-Host "    Created certificate Thumbprint=$($Cert.Thumbprint)"
        Remove-Item "Cert:\CurrentUser\My\$($Cert.Thumbprint)" -ErrorAction SilentlyContinue
    } else {
        $ExistingCert = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($DefaultPfx, $UsePwd)
        Write-Host "==> Reusing existing dev certificate: $DefaultPfx (Thumbprint=$($ExistingCert.Thumbprint))"
        if (-not (Test-Path $DefaultCer)) {
            [System.IO.File]::WriteAllBytes($DefaultCer, $ExistingCert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))
            Write-Host "    Exported public certificate: $DefaultCer"
        }
        $ExistingCert.Dispose()
    }

    $CertPfx = $DefaultPfx
    $CertPassword = $UsePwd
    Write-Host "    Public cert (no password, safe to trust/share): $DefaultCer"
}

if ($CertPfx) {
    if (-not $SignTool) { throw "signtool.exe not found for signing" }
    Write-Host "==> Signing MSIX..."
    $SignArgs = @("sign", "/fd", "SHA256", "/a", "/f", $CertPfx)
    if ($CertPassword) {
        $SignArgs += @("/p", $CertPassword)
    }
    $SignArgs += $MsixOut
    & $SignTool @SignArgs | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "signtool.exe failed" }
} else {
    Write-Host "==> Note: MSIX is unsigned. Pass -SelfSign (dev) or -CertPfx <path> before sideload installation."
}

# Remove temporary staging folder
Remove-Item $StagingRoot -Recurse -Force

Write-Host "`n==> Artifacts generated in $DistDir`:"
foreach ($Artifact in @($ZipOut, $SetupOut, $MsixOut)) {
    $Item = Get-Item $Artifact
    $Hash = (Get-FileHash $Artifact -Algorithm SHA256).Hash
    Write-Host ("  - {0} ({1:N0} bytes) SHA256={2}" -f $Item.Name, $Item.Length, $Hash)
}
