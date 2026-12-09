param(
    [Parameter(Mandatory)][string]$SdkRoot,
    [Parameter(Mandatory)][string]$NdkRoot,
    [Parameter(Mandatory)][string]$JavaHome,
    [Parameter(Mandatory)][string]$WorkDirectory,
    [Parameter(Mandatory)][string]$Keystore,
    [ValidateSet('arm64-v8a', 'x86_64')][string]$Abi = 'arm64-v8a',
    [string]$KeyAlias,
    [string]$OutputDirectory,
    [switch]$Qa
)

$ErrorActionPreference = 'Stop'
$project = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$SdkRoot = (Resolve-Path -LiteralPath $SdkRoot).Path
$NdkRoot = (Resolve-Path -LiteralPath $NdkRoot).Path
$JavaHome = (Resolve-Path -LiteralPath $JavaHome).Path
$Keystore = (Resolve-Path -LiteralPath $Keystore).Path
$work = (New-Item -ItemType Directory -Path $WorkDirectory -Force).FullName
$manifest = Join-Path $PSScriptRoot 'AndroidManifest.xml'
$manifestXml = [xml](Get-Content -Raw -LiteralPath $manifest)
$namespace = 'http://schemas.android.com/apk/res/android'
$minApi = $manifestXml.manifest.'uses-sdk'.GetAttribute('minSdkVersion', $namespace)
$version = $manifestXml.manifest.GetAttribute('versionName', $namespace)
$versionCode = $manifestXml.manifest.GetAttribute('versionCode', $namespace)
$baseApplicationId = $manifestXml.manifest.GetAttribute('package')
$qaBuild = $Qa -or $Abi -eq 'x86_64'
$applicationId = if ($qaBuild) { "$baseApplicationId.qa" } else { $baseApplicationId }
$activity = $manifestXml.manifest.application.activity.GetAttribute('name', $namespace)
if ($activity.StartsWith('.')) {
    $activity = $baseApplicationId + $activity
}
$nativeLibrary = 'libcrafting_table_mobile_platform.so'

$keystorePasswordEnv = if ($env:CRAFTING_TABLE_ANDROID_KEYSTORE_PASSWORD) {
    'CRAFTING_TABLE_ANDROID_KEYSTORE_PASSWORD'
} elseif ($env:ANTOU_ANDROID_KEYSTORE_PASSWORD) {
    'ANTOU_ANDROID_KEYSTORE_PASSWORD'
} else {
    throw 'Set CRAFTING_TABLE_ANDROID_KEYSTORE_PASSWORD to the password for the selected keystore.'
}
$keyPasswordEnv = if ($env:CRAFTING_TABLE_ANDROID_KEY_PASSWORD) {
    'CRAFTING_TABLE_ANDROID_KEY_PASSWORD'
} elseif ($env:ANTOU_ANDROID_KEY_PASSWORD) {
    'ANTOU_ANDROID_KEY_PASSWORD'
}
if (!$KeyAlias) {
    $KeyAlias = if ($keystorePasswordEnv -eq 'ANTOU_ANDROID_KEYSTORE_PASSWORD') { 'antou' } else { 'crafting-table' }
}

function Invoke-Tool([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$([IO.Path]::GetFileName($Program)) failed with exit code $LASTEXITCODE."
    }
}

$buildTools = Join-Path $SdkRoot 'build-tools/35.0.0'
$androidJar = Join-Path $SdkRoot 'platforms/android-35/android.jar'
$llvm = Join-Path $NdkRoot 'toolchains/llvm/prebuilt/windows-x86_64/bin'
$java = Join-Path $JavaHome 'bin/java.exe'
$javac = Join-Path $JavaHome 'bin/javac.exe'
$jar = Join-Path $JavaHome 'bin/jar.exe'
$aapt2 = Join-Path $buildTools 'aapt2.exe'
$d8 = Join-Path $buildTools 'lib/d8.jar'
$apksigner = Join-Path $buildTools 'lib/apksigner.jar'
$zipalign = Join-Path $buildTools 'zipalign.exe'
$clang = Join-Path $llvm 'clang.exe'
$archiver = Join-Path $llvm 'llvm-ar.exe'

foreach ($tool in @($androidJar, $java, $javac, $jar, $aapt2, $d8, $apksigner, $zipalign, $clang, $archiver)) {
    if (!(Test-Path -LiteralPath $tool -PathType Leaf)) {
        throw "Missing Android build prerequisite $tool."
    }
}

$target, $artifactAbi = switch ($Abi) {
    'arm64-v8a' { 'aarch64-linux-android', 'arm64' }
    'x86_64' { 'x86_64-linux-android', 'x86_64' }
}
if (!$OutputDirectory) {
    if ($qaBuild) {
        $OutputDirectory = Join-Path $work 'apk-qa'
    } else {
        $OutputDirectory = Join-Path $PSScriptRoot '../dist'
    }
}
$targetKey = $target.Replace('-', '_')
$cargoTargetKey = $targetKey.ToUpperInvariant()
$targetDirectory = Join-Path $work 'target'
$buildEnvironment = @{
    ANDROID_HOME = $SdkRoot
    ANDROID_NDK = $NdkRoot
    ANDROID_NDK_ROOT = $NdkRoot
    JAVA_HOME = $JavaHome
}
$buildEnvironment["CARGO_TARGET_${cargoTargetKey}_LINKER"] = $clang
$buildEnvironment["CARGO_TARGET_${cargoTargetKey}_RUSTFLAGS"] = "-C link-arg=--target=$target$minApi"
$buildEnvironment["CC_$targetKey"] = $clang
$buildEnvironment["CFLAGS_$targetKey"] = "--target=$target$minApi"
$buildEnvironment["AR_$targetKey"] = $archiver
$previousEnvironment = @{}
foreach ($name in $buildEnvironment.Keys) {
    $previousEnvironment[$name] = [Environment]::GetEnvironmentVariable($name)
    [Environment]::SetEnvironmentVariable($name, $buildEnvironment[$name])
}

Push-Location -LiteralPath $project
try {
    Invoke-Tool 'cargo' @('build', '--locked', '--profile', 'android-release', '--lib', '-p', 'crafting-table-mobile-platform',
        '--target', $target, '--target-dir', $targetDirectory)
} finally {
    Pop-Location
    foreach ($name in $previousEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previousEnvironment[$name])
    }
}

$stage = Join-Path $work ('package-' + [guid]::NewGuid().ToString('N'))
if ($qaBuild) {
    New-Item -ItemType Directory -Path $stage | Out-Null
    $app = $manifestXml.manifest.application
    foreach ($component in @($app.activity, $app.provider, $app.service)) {
        $name = $component.GetAttribute('name', $namespace)
        if ($name.StartsWith('.')) {
            [void]$component.SetAttribute('name', $namespace, "$baseApplicationId$name")
        }
    }
    [void]$manifestXml.manifest.SetAttribute('package', $applicationId)
    [void]$app.provider.SetAttribute('authorities', $namespace, "$applicationId.capture")
    [void]$app.SetAttribute('label', $namespace, '工作台验收')
    [void]$app.activity.SetAttribute('label', $namespace, '工作台验收')
    $manifest = Join-Path $stage 'AndroidManifest.xml'
    $manifestXml.Save($manifest)
}
$classes = Join-Path $stage 'classes'
$resources = Join-Path $stage 'res'
$libDirectory = Join-Path $stage "lib/$Abi"
New-Item -ItemType Directory -Path $classes, $resources, $libDirectory -Force | Out-Null
Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'res') -Directory | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination $resources -Recurse
}
$icons = (New-Item -ItemType Directory -Path (Join-Path $resources 'drawable-nodpi') -Force).FullName
Copy-Item -LiteralPath (Join-Path $project 'crates/app/ui/mark.png') -Destination (Join-Path $icons 'crafting_table_mark.png')
Copy-Item -LiteralPath (Join-Path $targetDirectory "$target/android-release/$nativeLibrary") -Destination $libDirectory

$sources = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'src') -Filter '*.java' -Recurse -File | ForEach-Object FullName)
Invoke-Tool $javac (@('--release', '8', '-Xlint:-options', '-classpath', $androidJar, '-encoding', 'UTF-8', '-d', $classes) + $sources)
$classArchive = Join-Path $stage 'classes.jar'
Invoke-Tool $jar @('--create', '--no-manifest', '--file', $classArchive, '-C', $classes, '.')
Invoke-Tool $java @('-cp', $d8, 'com.android.tools.r8.D8', '--release', '--min-api', $minApi, '--lib', $androidJar, '--output', $stage, $classArchive)

$flat = Join-Path $stage 'resources.zip'
$unsigned = Join-Path $stage 'unsigned.apk'
$aligned = Join-Path $stage 'aligned.apk'
$signed = Join-Path $stage 'signed.apk'
Invoke-Tool $aapt2 @('compile', '--dir', $resources, '-o', $flat)
Invoke-Tool $aapt2 @('link', '-I', $androidJar, '--manifest', $manifest,
    '-A', (Join-Path $PSScriptRoot 'assets'), '-o', $unsigned, $flat)
Invoke-Tool $jar @('--update', '--no-manifest', '--file', $unsigned,
    '-C', $stage, 'classes.dex', '-C', $stage, "lib/$Abi/$nativeLibrary")
Invoke-Tool $zipalign @('-f', '-P', '16', '4', $unsigned, $aligned)

$signing = @('-jar', $apksigner, 'sign', '--ks', $Keystore, '--ks-key-alias', $KeyAlias,
    '--ks-pass', "env:$keystorePasswordEnv", '--v4-signing-enabled', 'false')
if ($keyPasswordEnv) {
    $signing += @('--key-pass', "env:$keyPasswordEnv")
}
Invoke-Tool $java ($signing + @('--out', $signed, $aligned))
Invoke-Tool $java @('-jar', $apksigner, 'verify', '--print-certs', $signed)
Invoke-Tool $zipalign @('-c', '-P', '16', '4', $signed)
$badging = Invoke-Tool $aapt2 @('dump', 'badging', $signed)
$nativeCode = $badging | Where-Object { $_ -like 'native-code:*' }
if ($nativeCode -ne "native-code: '$Abi'") {
    throw "The APK native-code entry does not match $Abi."
}
if (-not ($badging -like "package: name='$applicationId' versionCode='$versionCode' versionName='$version'*")) {
    throw 'The APK application ID or version does not match the manifest.'
}
if (-not ($badging -like "launchable-activity: name='$activity'*")) {
    throw 'The APK launcher activity does not match the manifest.'
}

$destination = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName
$suffix = if ($qaBuild) { '-qa' } else { '' }
$apk = Join-Path $destination "Crafting-Table-$version-android-$artifactAbi$suffix.apk"
Copy-Item -LiteralPath $signed -Destination $apk -Force
Get-FileHash -LiteralPath $apk -Algorithm SHA256
