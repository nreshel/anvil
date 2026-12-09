# Shared helper for the setup scripts: reads anvil.toml.
#
# This is a deliberately tiny reader for the simple TOML subset anvil.toml uses:
#   [section]
#   key = "basic string"   (no escape sequences)
#   key = 'literal string' (use this for Windows paths)
#   key = 123 / 1.5 / true / false
#   key = ["array", 'of', "strings"] (may span lines)   (Milestone 3: [tools] shell)
#   # comments
# The Rust code (Milestone 1+) will use the real `toml` crate with serde instead.

function Read-AnvilConfig {
    param([Parameter(Mandatory)][string]$Path)

    if (-not (Test-Path -LiteralPath $Path)) { throw "Config file not found: $Path" }

    # Keys before the first [section] (like `profile = ...`) go under the name ''.
    $config = @{ '' = @{} }
    $section = ''
    $lineNo = 0
    $array = $null
    foreach ($raw in Get-Content -LiteralPath $Path -Encoding UTF8) {
        $lineNo++
        $line = $raw.Trim()
        if ($line -eq '' -or $line.StartsWith('#')) { continue }

        # Join multiline string arrays such as [agent].allowed_commands.
        if ($null -ne $array) {
            $line = "$array $line"
            $array = $null
        }
        if ($line -match '^[A-Za-z0-9_-]+\s*=\s*\[' -and $line -notmatch '\]\s*(#.*)?$') {
            $array = $line
            continue
        }

        if ($line -match '^\[([A-Za-z0-9_.-]+)\]$') {
            $section = $Matches[1]
            $config[$section] = @{}
            continue
        }

        if ($line -notmatch '^([A-Za-z0-9_-]+)\s*=\s*(.+)$') {
            throw "${Path}:${lineNo}: cannot parse this line: $raw"
        }
        $key = $Matches[1]
        $rest = $Matches[2]

        if ($rest -match '^"([^"]*)"') { $value = $Matches[1] }
        elseif ($rest -match "^'([^']*)'") { $value = $Matches[1] }
        elseif ($rest -match '^\[(.*)\]\s*(#.*)?$') {
            # A one-line array of strings. Each item is "basic" or 'literal'.
            $items = [regex]::Matches($Matches[1], '"([^"]*)"|''([^'']*)''')
            $value = @($items | ForEach-Object {
                if ($_.Groups[1].Success) { $_.Groups[1].Value } else { $_.Groups[2].Value }
            })
        }
        else {
            $bare = ($rest -replace '\s+#.*$', '').Trim()
            if ($bare -eq 'true') { $value = $true }
            elseif ($bare -eq 'false') { $value = $false }
            elseif ($bare -match '^-?\d+$') { $value = [int64]$bare }
            elseif ($bare -match '^-?\d+\.\d+$') { $value = [double]::Parse($bare, [Globalization.CultureInfo]::InvariantCulture) }
            else { throw "${Path}:${lineNo}: unsupported value '$bare' (quote strings)" }
        }
        $config[$section][$key] = $value
    }
    if ($null -ne $array) { throw "${Path}:${lineNo}: unterminated array" }
    return $config
}

# Returns the [profiles.<name>] table: the one named, or the file's default `profile`.
function Get-AnvilProfile {
    param([Parameter(Mandatory)][hashtable]$Config, [string]$Name)
    if (-not $Name) { $Name = $Config[''].profile }
    if (-not $Name) { throw "anvil.toml has no top-level 'profile = ...' setting" }
    $p = $Config["profiles.$Name"]
    if (-not $p) {
        $names = ($Config.Keys | Where-Object { $_ -like 'profiles.*' } | ForEach-Object { $_.Substring(9) }) -join ', '
        throw "there is no profile named '$Name' (available: $names)"
    }
    $p['name'] = $Name
    return $p
}
