$ErrorActionPreference = "Stop"
Push-Location (Join-Path $PSScriptRoot "../..")
try {
    cargo run --locked --release --target-dir target -p dict -- build --luna assets/dicts/luna_pinyin.dict.yaml --essay assets/dicts/essay.txt --wubi assets/dicts/wubi86.dict.yaml --t2s assets/dicts/t2s.txt --out assets/dicts/hyacinth.dict.bin
    if ($LASTEXITCODE) { throw "Dictionary build failed" }
    cargo build --locked --release --target-dir target -p hyacinth-windows
    if ($LASTEXITCODE) { throw "TSF build failed" }
    cargo build --locked --release --target-dir target -p hyacinth-setup --features bundle
    if ($LASTEXITCODE) { throw "Installer build failed" }
    New-Item -ItemType Directory -Force -Path dist | Out-Null
    Copy-Item -LiteralPath target/release/hyacinth-setup.exe -Destination dist/Hyacinth-Setup.exe -Force
    Get-Item dist/Hyacinth-Setup.exe
} finally {
    Pop-Location
}
