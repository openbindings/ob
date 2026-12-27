using namespace System.Management.Automation
using namespace System.Management.Automation.Language

$obCommands = ConvertFrom-Json -InputObject '__OB_COMMANDS__'
Register-ArgumentCompleter -Native -CommandName 'ob' -ScriptBlock ({
    param($wordToComplete, $commandAst, $cursorPosition)
    $path = 'ob'
    $entry = $obCommands.ob
    $expect = $null
    $positionals = $false
    $ended = $false
    $start = $cursorPosition - $wordToComplete.Length
    # The words of files and registered interfaces, which only ob can tell: a
    # line for each, with a tab between the word and what it is. The status is 0
    # where only these can stand there.
    $before = @(foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {
        if ($element.Extent.EndOffset -gt $start) { break }
        if ($element -is [StringConstantExpressionAst]) { $element.Value } else { $element.Extent.Text }
    })
    $ob = Get-Command ob -CommandType Application -ErrorAction Ignore | Select-Object -First 1
    # Only a program itself is asked. PowerShell leaves the arguments of a .cmd
    # or .bat file for cmd.exe to read, which could run what has been typed.
    if ($ob -and $ob.Extension -in '', '.exe' -and !($before.Count -and ('__OB_ALONE__'.Split(' ') -ccontains $before[0]))) {
        $status = $global:LASTEXITCODE
        $PSNativeCommandUseErrorActionPreference = $false
        $found = @(& $ob ob-complete "--last=$wordToComplete" @before 2>$null)
        $only = $global:LASTEXITCODE -eq 0
        $global:LASTEXITCODE = $status
        foreach ($line in $found) {
            $word, $said = $line -split "`t", 2
            if (!$said) { $said = $word }
            # Bare, a comma makes two words, @ at the start a variable, and --%
            # ends PowerShell's own reading of the line.
            $typed = if ($word -match '[@,%]') { "'$word'" } else { $word }
            [CompletionResult]::new($typed, $word, [CompletionResultType]::ParameterValue, $said)
        }
        if ($only) { return }
    }
    foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {
        if ($element.Extent.EndOffset -gt $start) { break }
        $word = $element.Extent.Text
        if ($expect) { $expect = $null; continue }
        if ($ended) { continue }
        if ($word -ceq '--') { $ended = $true; continue }
        if ($entry.takes_value -ccontains $word) { $expect = $word; continue }
        if ($word.StartsWith('-')) { continue }
        if (!$positionals -and ($entry.commands -ccontains $word)) {
            $path += " $word"
            $entry = $obCommands.PSObject.Properties[$path].Value
        } else { $positionals = $true }
    }
    $prefix = ''
    $fragment = $wordToComplete
    if (!$expect -and $fragment -cmatch '^(-[^=]+)=(.*)$') {
        $expect = $Matches[1]
        $prefix = "$expect="
        $fragment = $Matches[2]
    }
    if ($expect) {
        $property = $entry.choices.PSObject.Properties[$expect]
        if (!$property) { return }
        $items = $property.Value
    } elseif ($ended) {
        $items = @()
    } else {
        $items = @($entry.flags)
        if (!$positionals) { $items += @($entry.commands) + @($entry.values) }
    }
    foreach ($item in $items) {
        if (!$item.StartsWith($fragment, [StringComparison]::Ordinal)) { continue }
        $type = if ($item.StartsWith('-')) { [CompletionResultType]::ParameterName }
                else { [CompletionResultType]::ParameterValue }
        [CompletionResult]::new("$prefix$item", $item, $type, $item)
    }
    # PowerShell itself offers the names of files only where nothing is given.
    if ($entry.files -and !$expect -and !$fragment.StartsWith('-')) {
        [CompletionCompleters]::CompleteFilename($wordToComplete)
    }
}.GetNewClosure())
