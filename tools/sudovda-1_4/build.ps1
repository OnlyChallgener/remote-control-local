#Requires -Version 7.2
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $OutputDirectory
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Tool([string] $File, [string[]] $Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$File exited with $LASTEXITCODE" }
}

function Sign-AndTimestamp([string] $Path) {
    Invoke-Tool $signTool @('sign', '/s', $storeName, '/sha1', $cert.Thumbprint, '/fd', 'SHA256', $Path)
    foreach ($url in @('http://timestamp.digicert.com', 'http://timestamp.sectigo.com')) {
        $timestampArgs = @('timestamp', '/tr', $url, '/td', 'SHA256', $Path)
        & $signTool @timestampArgs
        if ($LASTEXITCODE -eq 0) { return }
        Write-Warning "RFC 3161 timestamp at $url failed: exit $LASTEXITCODE"
    }
    throw "No RFC 3161 timestamp for $Path"
}

$revision = 'a4b09fa2aa731a964d0cb5d139cb1e6240e4da12'
$out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
if (Test-Path -LiteralPath $out) { throw "Choose a new output directory: $out" }
$pf = [Environment]::GetFolderPath('ProgramFilesX86')
$vswhere = Join-Path $pf 'Microsoft Visual Studio\Installer\vswhere.exe'
$msbuild = Invoke-Tool $vswhere @('-latest', '-version', '[17.0,18.0)', '-products', '*',
    '-requires', 'Microsoft.Component.MSBuild', '-find', 'MSBuild\Current\Bin\MSBuild.exe')
if (-not $msbuild) { throw 'Visual Studio 2022 MSBuild not found' }
# The Windows 2022 runner has a matching WDK and SDK under this kit version.
$kitVersion = '10.0.26100.0'
$kitBin = Join-Path $pf "Windows Kits\10\bin\$kitVersion"
$signTool = Join-Path $kitBin 'x64\signtool.exe'
$inf2cat = Join-Path $kitBin 'x86\Inf2Cat.exe'
foreach ($tool in @($signTool, $inf2cat)) {
    if (!(Test-Path -LiteralPath $tool -PathType Leaf)) { throw "Missing SDK/WDK tool: $tool" }
}

$encoded = $env:SUDOVDA_SIGN_PFX_B64
$password = $env:SUDOVDA_SIGN_PFX_PASS
if ([bool]$encoded -ne [bool]$password) { throw 'Configure both PFX secrets or neither' }
$id = [guid]::NewGuid().ToString('N')
$temp = [IO.Directory]::CreateDirectory((Join-Path ([IO.Path]::GetTempPath()) "sudovda-$id")).FullName
$src = Join-Path $temp 'src'
$build = Join-Path $temp 'build'
$pkg = Join-Path $temp 'package'
$cert = $null
$store = $null
$env:SUDOVDA_SIGN_PFX_B64 = $null
$env:SUDOVDA_SIGN_PFX_PASS = $null
try {
    Invoke-Tool git @('init', '--quiet', $src)
    Invoke-Tool git @('-C', $src, 'config', 'core.autocrlf', 'false')
    Invoke-Tool git @('-C', $src, 'fetch', '--no-tags', '--depth=1', 'https://github.com/SudoMaker/SudoVDA.git', $revision)
    Invoke-Tool git @('-C', $src, 'checkout', '--detach', $revision)
    Invoke-Tool git @('-C', $src, 'apply', (Join-Path $PSScriptRoot 'sudovda-iddcx14.patch'))

    $project = Join-Path $src 'Virtual Display Driver (HDR)\SudoVDA\SudoVDA.vcxproj'
    Invoke-Tool $msbuild @($project, '/t:Build', '/p:Configuration=Release', '/p:Platform=x64',
        "/p:WindowsTargetPlatformVersion=$kitVersion", '/p:SignMode=Off', '/p:EnableInf2Cat=false',
        "/p:OutDir=$build/", "/p:IntDir=$temp/obj/")
    [void][IO.Directory]::CreateDirectory($pkg)
    $dll = Join-Path $pkg 'SudoVDA.dll'
    $inf = Join-Path $pkg 'SudoVDA.inf'
    $cat = Join-Path $pkg 'sudovda.cat'
    Copy-Item -LiteralPath (Join-Path $build 'SudoVDA.dll') -Destination $dll
    Invoke-Tool python @('-B', (Join-Path $PSScriptRoot 'check-bind.py'), $dll)
    $infText = [IO.File]::ReadAllText((Join-Path $build 'SudoVDA.inf'))
    foreach ($required in @('CatalogFile\s*=\s*sudovda\.cat', 'UmdfLibraryVersion\s*=\s*2\.25\.0',
        'UmdfExtensions\s*=\s*IddCx0102', '%DeviceName%\s*=\s*SudoVDA_Install,\s*Root\\SudoMaker\\SudoVDA',
        '%DeviceName%\s*=\s*SudoVDA_Install,\s*SudoVDA')) {
        if ($infText -notmatch "(?im)^\s*$required[ \t]*(?:;[^\r\n]*)?\r?$") { throw "Incorrect INF: $required" }
    }
    $driverVer = [regex]'(?im)^DriverVer\s*=[^\r\n]*'
    if ($driverVer.Matches($infText).Count -ne 1) { throw 'Expected one DriverVer directive' }
    $now = [datetime]::UtcNow.Date
    if ($now -lt [datetime]'2025-07-14') { throw 'Clock cannot produce a DriverVer newer than the bundled driver' }
    $date = $now.ToString('MM/dd/yyyy', [cultureinfo]::InvariantCulture)
    [IO.File]::WriteAllText($inf, $driverVer.Replace($infText, "DriverVer=$date,2.0.0.1"), [Text.Encoding]::Unicode)

    if ($encoded) {
        # The PFX and password never go into the checkout, a file or a child command line.
        $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
            [Convert]::FromBase64String($encoded), $password,
            [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::UserKeySet)
        if (!$cert.HasPrivateKey) { throw 'PFX contains no signing private key' }
        $storeName = "SudoVDA-$id"
        $store = [Security.Cryptography.X509Certificates.X509Store]::new($storeName, 'CurrentUser')
        $store.Open('ReadWrite')
        $store.Add($cert)
    } else {
        $storeName = 'My'
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -HashAlgorithm SHA256 -KeyAlgorithm RSA -KeyLength 3072 -KeyExportPolicy NonExportable -Subject 'CN=remote-control-sudovda-v1.4' -NotAfter (Get-Date).AddYears(10) -CertStoreLocation 'Cert:\CurrentUser\My'
    }

    # Freeze the signed, timestamped payload before catalog generation.
    Sign-AndTimestamp $dll
    Invoke-Tool $inf2cat @("/driver:$pkg", '/os:10_19H1_X64,10_VB_X64,ServerFE_X64,10_CO_X64,10_NI_X64')
    Sign-AndTimestamp $cat
    # PowerShell maps CERT_E_UNTRUSTEDROOT to UnknownError. Compare the localized
    # Win32 message so malformed signatures and explicitly distrusted signers still fail.
    $untrustedRoot = [ComponentModel.Win32Exception]::new(-2146762487).Message
    foreach ($file in @($dll, $cat)) {
        $sig = Get-AuthenticodeSignature -LiteralPath $file
        # Self-signed chains need not be trusted on the build host.
        $rootOnly = $sig.Status -eq 'UnknownError' -and $sig.StatusMessage -eq $untrustedRoot
        if (($sig.Status -ne 'Valid' -and !$rootOnly) -or !$sig.SignerCertificate -or
            $sig.SignerCertificate.Thumbprint -ne $cert.Thumbprint -or !$sig.TimeStamperCertificate) {
            throw "Authenticode verification failed for $file ($($sig.Status)): $($sig.StatusMessage)"
        }
    }
    [IO.File]::WriteAllBytes((Join-Path $pkg 'sudovda.cer'), $cert.Export('Cert'))
    Write-Output "DER certificate SHA-1: $($cert.Thumbprint)"
    foreach ($file in @('SudoVDA.dll', 'SudoVDA.inf', 'sudovda.cat', 'sudovda.cer')) {
        $hash = Get-FileHash -LiteralPath (Join-Path $pkg $file) -Algorithm SHA256
        Write-Output "$($hash.Hash)  $file"
    }
    Move-Item -LiteralPath $pkg -Destination $out
} finally {
    $env:SUDOVDA_SIGN_PFX_B64 = $encoded
    $env:SUDOVDA_SIGN_PFX_PASS = $password
    try {
        if ($store) {
            $store.Close()
            if (Test-Path -LiteralPath "Cert:\CurrentUser\$storeName") {
                Remove-Item -LiteralPath "Cert:\CurrentUser\$storeName" -Recurse -Force
            }
        } elseif ($cert -and !$encoded) {
            Remove-Item -LiteralPath "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -Force
        }
    } finally {
        if ($cert) { $cert.Dispose() }
        Remove-Item -LiteralPath $temp -Recurse -Force
    }
}
