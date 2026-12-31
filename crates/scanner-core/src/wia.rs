use crate::{ScanOptions, ScannedPage, ScannerError, ScannerInfo};

/// Lists connected Windows WIA scanner devices (USB and network scanners).
/// On Windows this runs hidden with zero console flash and requires no external scripts.
#[cfg(windows)]
pub fn list_scanners() -> Result<Vec<ScannerInfo>, ScannerError> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$dm = New-Object -ComObject WIA.DeviceManager
$list = @()
foreach ($info in $dm.DeviceInfos) {
  if ($info.Type -eq 1) {
    $name = ''
    $mfg = ''
    try { $name = [string]$info.Properties['Name'].Value } catch { $name = [string]$info.DeviceID }
    try { $mfg = [string]$info.Properties['Manufacturer'].Value } catch { $mfg = '' }
    $list += [PSCustomObject]@{ id = [string]$info.DeviceID; name = $name; manufacturer = $mfg }
  }
}
ConvertTo-Json -InputObject @($list) -Compress
"#;
    let out = run_hidden_powershell(script, None)?;
    let trimmed = out.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }
    let scanners: Vec<ScannerInfo> = serde_json::from_str(trimmed)
        .map_err(|e| ScannerError::Device(format!("Failed to parse scanner list: {e}")))?;
    Ok(scanners)
}

#[cfg(not(windows))]
pub fn list_scanners() -> Result<Vec<ScannerInfo>, ScannerError> {
    Err(ScannerError::UnsupportedPlatform)
}

/// Scans one page (flatbed) or multiple pages (ADF feeder) from the selected WIA scanner.
/// Automatically normalizes HP/Canon/Epson/Brother outputs (JPEG, BMP, TIFF, PNG) into JPEG bytes.
#[cfg(windows)]
pub fn scan_pages(options: &ScanOptions) -> Result<Vec<ScannedPage>, ScannerError> {
    let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$cfgJson = [System.Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($env:HLC_SCAN_CFG))
$cfg = $cfgJson | ConvertFrom-Json

$FormatJpeg = '{B96B3CAE-0728-11D3-9D7B-0000F81EF32E}'
$FormatBmp  = '{B96B3CAB-0728-11D3-9D7B-0000F81EF32E}'

function Set-WiaProp($props, [int]$propId, $val) {
  try {
    foreach ($p in $props) {
      if ($p.PropertyID -eq $propId) {
        $p.Value = $val
        return
      }
    }
  } catch {}
}

function Convert-WiaImageToPage($imgFile) {
  $bytes = [byte[]]$imgFile.FileData.BinaryData
  $msIn = New-Object System.IO.MemoryStream(,$bytes)
  $img = [System.Drawing.Image]::FromStream($msIn)
  $msOut = New-Object System.IO.MemoryStream
  try {
    $w = [int]$img.Width
    $h = [int]$img.Height
    $codec = [System.Drawing.Imaging.ImageCodecInfo]::GetImageEncoders() |
      Where-Object { $_.MimeType -eq 'image/jpeg' } |
      Select-Object -First 1
    $encParams = New-Object System.Drawing.Imaging.EncoderParameters(1)
    $encParams.Param[0] = New-Object System.Drawing.Imaging.EncoderParameter(
      [System.Drawing.Imaging.Encoder]::Quality,
      [long]88
    )
    if ($codec) {
      $img.Save($msOut, $codec, $encParams)
    } else {
      $img.Save($msOut, [System.Drawing.Imaging.ImageFormat]::Jpeg)
    }
    return [PSCustomObject]@{
      mimeType = 'image/jpeg'
      base64   = [Convert]::ToBase64String($msOut.ToArray())
      width    = $w
      height   = $h
    }
  } finally {
    $img.Dispose()
    $msIn.Dispose()
    $msOut.Dispose()
  }
}

$dpi = if ($cfg.dpi -and [int]$cfg.dpi -ge 75) { [int]$cfg.dpi } else { 200 }
$intent = switch ([string]$cfg.colorMode) { 'gray' { 2 } 'bw' { 4 } default { 1 } }
$useFeeder = [bool]$cfg.feeder
$maxPages = if ($useFeeder -and $cfg.maxPages -gt 0) { [int]$cfg.maxPages } elseif ($useFeeder) { 50 } else { 1 }

$dm = New-Object -ComObject WIA.DeviceManager
$targetInfo = $null
foreach ($info in $dm.DeviceInfos) {
  if ($info.Type -eq 1) {
    if (-not $cfg.deviceId -or [string]$info.DeviceID -eq [string]$cfg.deviceId) {
      $targetInfo = $info
      break
    }
  }
}
if (-not $targetInfo) {
  throw 'NO_SCANNER_FOUND'
}

$device = $targetInfo.Connect()
# 3088 = WIA_DPS_DOCUMENT_HANDLING_SELECT (1 = feeder, 2 = flatbed)
Set-WiaProp $device.Properties 3088 $(if ($useFeeder) { 1 } else { 2 })

$item = $device.Items[1]
# 6146 = Intent, 6147/6148 = Horizontal/Vertical DPI
Set-WiaProp $item.Properties 6146 $intent
Set-WiaProp $item.Properties 6147 $dpi
Set-WiaProp $item.Properties 6148 $dpi

$pages = @()
for ($i = 0; $i -lt $maxPages; $i++) {
  try {
    try {
      $imgFile = $item.Transfer($FormatJpeg)
    } catch {
      # Some HP/older WIA drivers only transfer uncompressed BMP reliably
      $imgFile = $item.Transfer($FormatBmp)
    }
    $pages += Convert-WiaImageToPage $imgFile
  } catch {
    # 0x80210003 = WIA_ERROR_PAPER_EMPTY: stop feeder cleanly after last page
    $hr = $_.Exception.HResult
    if ($i -gt 0 -and ($hr -eq -2145320957 -or $_.Exception.Message -match 'empty|no more|paper')) {
      break
    }
    throw
  }
}

ConvertTo-Json -InputObject @($pages) -Compress
"#;
    let cfg_json = serde_json::to_string(options)?;
    let out = run_hidden_powershell(script, Some(&cfg_json))?;
    let trimmed = out.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Err(ScannerError::Device("Scanner returned no pages.".to_string()));
    }
    let pages: Vec<ScannedPage> = serde_json::from_str(trimmed)
        .map_err(|e| ScannerError::Device(format!("Failed to parse scanned pages: {e}")))?;
    if pages.is_empty() {
        return Err(ScannerError::Device("Scanner returned no pages.".to_string()));
    }
    Ok(pages)
}

#[cfg(not(windows))]
pub fn scan_pages(_options: &ScanOptions) -> Result<Vec<ScannedPage>, ScannerError> {
    Err(ScannerError::UnsupportedPlatform)
}

#[cfg(windows)]
fn run_hidden_powershell(script: &str, cfg_json: Option<&str>) -> Result<String, ScannerError> {
    use base64::engine::general_purpose::STANDARD as BASE64;
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Encode PowerShell script as UTF-16LE base64 for -EncodedCommand (zero escaping/injection risks)
    let utf16: Vec<u8> = script
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    let encoded = BASE64.encode(utf16);

    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-EncodedCommand",
        &encoded,
    ])
    .creation_flags(CREATE_NO_WINDOW);

    if let Some(json) = cfg_json {
        cmd.env("HLC_SCAN_CFG", BASE64.encode(json.as_bytes()));
    }

    let output = cmd.output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if stderr.contains("NO_SCANNER_FOUND") {
            return Err(ScannerError::NoScannerFound);
        }
        return Err(ScannerError::Device(if stderr.is_empty() {
            "Scanner operation failed.".to_string()
        } else {
            stderr
        }));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
