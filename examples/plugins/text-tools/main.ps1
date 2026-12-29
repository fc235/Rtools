$ErrorActionPreference = 'Stop'
$utf8 = [Text.UTF8Encoding]::new($false)
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), $utf8)
$request = $reader.ReadToEnd() | ConvertFrom-Json
$text = [string]$request.input

if ($text.Length -eq 0) {
    $response = @{ error = "请输入文字，例如 /$($request.command) Hello，或选中文字后长按中键选择此命令" }
} else {
    $response = switch ($request.command) {
        'upper'  { @{ text = $text.ToUpperInvariant() } }
        'lower'  { @{ text = $text.ToLowerInvariant() } }
        'length' { @{ text = [string][Globalization.StringInfo]::ParseCombiningCharacters($text).Length } }
        default  { @{ error = '不支持的命令' } }
    }
}

$writer = [IO.StreamWriter]::new([Console]::OpenStandardOutput(), $utf8)
$writer.WriteLine(($response | ConvertTo-Json -Compress))
$writer.Flush()
