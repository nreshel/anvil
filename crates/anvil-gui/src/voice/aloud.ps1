# Reads aloud what aloud.rs sends: a line for each passage, its language (or
# nothing), a tab and the text. Answers "said", or "problem" and why.
$ErrorActionPreference = 'Stop'
$lines = New-Object IO.StreamReader([Console]::OpenStandardInput(), (New-Object Text.UTF8Encoding $false))
try {
    if ($env:ANVIL_SAY_TO -ne 'pretend') {
        Add-Type -AssemblyName System.Speech
        $voice = New-Object System.Speech.Synthesis.SpeechSynthesizer
        if ($env:ANVIL_SAY_TO -eq 'nowhere') { $voice.SetOutputToNull() }
        $usual = $voice.Voice
    }
    while ($null -ne ($line = $lines.ReadLine())) {
        $language, $text = $line -split "`t", 2
        if ($voice) {
            $name = $usual.Name
            if ($language -and $usual.Culture.TwoLetterISOLanguageName -ne $language) {
                $other = $voice.GetInstalledVoices() | Where-Object {
                    $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq $language
                } | Select-Object -First 1
                if ($other) { $name = $other.VoiceInfo.Name }
            }
            if ($voice.Voice.Name -ne $name) { $voice.SelectVoice($name) }
            $voice.Speak($text)
        }
        [Console]::Out.WriteLine('said')
    }
} catch {
    [Console]::Out.WriteLine('problem ' + ($_.Exception.Message -replace '\s+', ' '))
}
