# Build and sign the ESP32 firmware into firmware/dist, or dist-esp32s3. Uses
# Docker, or a native ESP-IDF when IDF_PATH is set (run its export.ps1 first).
#
# Options:
#   --chip NAME         esp32 (default) or esp32s3
#   --key PATH          signing key (default
#                       %USERPROFILE%\.shedwatch\esp32-signing-key.pem, or
#                       esp32s3-signing-key.pem; created if missing)
#   --generate-key      also create the --key file if missing (or -GenerateKey)
#   --test-image NAME   build a deliberately faulty image into dist-<name>
#                       (dist-esp32s3-<name> for the S3);
#                       names are in main/Kconfig.projbuild
$ErrorActionPreference = 'Stop'

$image = 'espressif/idf:v5.5.1'
$chip = 'esp32'
$key = ''
$explicit = $false
$generateKey = $false
$testImage = 'NONE'
for ($i = 0; $i -lt $args.Count; $i++) {
    if ($args[$i] -in '--generate-key', '-GenerateKey') { $generateKey = $true; continue }
    if ($args[$i] -notin '--chip', '--key', '--test-image') { throw "unknown option: $($args[$i])" }
    if (-not $args[$i + 1]) { throw "$($args[$i]) needs a value" }
    switch ($args[$i]) {
        '--chip' { $chip = $args[$i + 1] }
        '--key' { $key = $args[$i + 1]; $explicit = $true }
        '--test-image' { $testImage = $args[$i + 1] }
    }
    $i++
}
if ($chip -cnotin 'esp32', 'esp32s3') { throw "unknown chip: $chip" }
if (-not $explicit) { $key = Join-Path $env:USERPROFILE ".shedwatch\$chip-signing-key.pem" }

$key = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($key)
if ($explicit -and -not $generateKey -and -not (Test-Path -LiteralPath $key)) {
    throw "No signing key at $key. Pass --generate-key to create one."
}
$keyDir = Split-Path $key
$keyName = Split-Path $key -Leaf
New-Item -ItemType Directory -Force $keyDir | Out-Null

$git = 'unknown'
if (Get-Command git -ErrorAction SilentlyContinue) {
    $ErrorActionPreference = 'Continue'
    $label = git -C $PSScriptRoot describe --always --dirty --abbrev=7 --exclude '*' 2>$null
    $ErrorActionPreference = 'Stop'
    if ($label) { $git = $label }
}

# Invoke-Step none|ro|rw <build.py arguments>: the first says how the key is mounted
function Invoke-Step($access, [string[]]$stepArgs) {
    $stepArgs += '--chip', $chip, '--test-image', $testImage
    if ($env:IDF_PATH) {
        if ($access -ne 'none') { $stepArgs += '--key', $key }
        & python "$PSScriptRoot\build.py" @stepArgs
    } else {
        $docker = 'run', '--rm', '--network', 'none',
            '--mount', "type=bind,source=$PSScriptRoot,target=/firmware", '-w', '/firmware'
        if ($access -eq 'ro') {
            $docker += '--mount', "type=bind,source=$key,target=/key.pem,readonly"
            $stepArgs += '--key', '/key.pem'
        } elseif ($access -eq 'rw') {
            $docker += '--mount', "type=bind,source=$keyDir,target=/keys"
            $stepArgs += '--key', "/keys/$keyName"
        }
        & docker @docker $image python build.py @stepArgs
    }
    if ($LASTEXITCODE) { throw "build.py $($stepArgs[0]) failed" }
}

if (-not (Test-Path -LiteralPath $key)) {
    Invoke-Step rw keygen
    Write-Output "Back up $key. Without it, devices flashed with this key can only be updated over USB."
}
Invoke-Step ro pubkey
Invoke-Step none 'build', '--git', $git
Invoke-Step ro 'sign', '--git', $git
