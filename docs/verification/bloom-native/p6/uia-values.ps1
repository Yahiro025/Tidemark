param([long]$Hwnd)

# P6 follow-up to p2/uia-probe.ps1: same descendant walk, but it also reports
# the state each control exposes, so the AccessKit tree can be checked for
# names and values rather than names alone.

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$el = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]$Hwnd)
if (-not $el) {
    "probe_result=no_element_for_handle"
    exit 1
}

$all = $el.FindAll(
    [System.Windows.Automation.TreeScope]::Descendants,
    [System.Windows.Automation.Condition]::TrueCondition
)
"descendants=$($all.Count)"
for ($i = 0; $i -lt $all.Count; $i++) {
    $node = $all.Item($i)
    $d = $node.Current
    $state = ""

    $pattern = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
        $state = "toggle=$($pattern.Current.ToggleState)"
    } elseif ($node.TryGetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern, [ref]$pattern)) {
        $state = "range=$($pattern.Current.Value)"
    } elseif ($node.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$pattern)) {
        $state = "value='$($pattern.Current.Value)'"
    } elseif ($node.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) {
        $state = "selected=$($pattern.Current.IsSelected)"
    }

    "desc[$i] type=$($d.ControlType.ProgrammaticName) name='$($d.Name)' $state"
}
