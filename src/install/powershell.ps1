using namespace System.Management.Automation
using namespace System.Management.Automation.Language

$obCommands = ConvertFrom-Json -InputObject '__OB_COMMANDS__'
Register-ArgumentCompleter -Native -CommandName 'ob' -ScriptBlock ({
    param($wordToComplete, $commandAst, $cursorPosition)
    $path = 'ob'
    $entry = $obCommands.ob
    $expect = $null
    $positionals = $false
    $start = $cursorPosition - $wordToComplete.Length
    foreach ($element in ($commandAst.CommandElements | Select-Object -Skip 1)) {
        if ($element.Extent.EndOffset -gt $start) { break }
        $word = $element.Extent.Text
        if ($expect) { $expect = $null; continue }
        if ($word -ceq '--') { return }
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
}.GetNewClosure())
