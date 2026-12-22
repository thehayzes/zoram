param([string]$Archive)

$ErrorActionPreference = 'Stop'
$expected = '8e3e9c826375352e29cb2614fe44f3d7a4b0ff7b8028ad7a456af9d949a7e8b0'
$temporaryArchive = $null
if (-not $Archive) {
    $temporaryArchive = [System.IO.Path]::GetTempFileName()
    $Archive = $temporaryArchive
}

try {
    if ($temporaryArchive) {
        Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/microsoft/onnxruntime/releases/download/v1.24.2/onnxruntime-win-x64-1.24.2.zip' -OutFile $Archive
    }
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $Archive).Hash -ne $expected) {
        throw 'ONNX Runtime archive checksum does not match the pinned release.'
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $Archive).Path)
    try {
        $files = @{
            'onnxruntime-win-x64-1.24.2/lib/onnxruntime.dll' = 'onnxruntime.dll'
            'onnxruntime-win-x64-1.24.2/lib/onnxruntime_providers_shared.dll' = 'onnxruntime_providers_shared.dll'
            'onnxruntime-win-x64-1.24.2/LICENSE' = 'onnxruntime-LICENSE.txt'
            'onnxruntime-win-x64-1.24.2/ThirdPartyNotices.txt' = 'onnxruntime-ThirdPartyNotices.txt'
        }
        New-Item -ItemType Directory -Force -Path 'target\release' | Out-Null
        foreach ($name in $files.Keys) {
            $entry = $zip.GetEntry($name)
            if (-not $entry) { throw "ONNX Runtime archive is missing $name." }
            $destination = Join-Path (Resolve-Path 'target\release').Path $files[$name]
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destination, $true)
        }
    } finally {
        $zip.Dispose()
    }
} finally {
    if ($temporaryArchive) { Remove-Item -LiteralPath $temporaryArchive -Force }
}
