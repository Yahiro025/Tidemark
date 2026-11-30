param([long]$Hwnd)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$el = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]$Hwnd)
if (-not $el) {
    "probe_result=no_element_for_handle"
    exit 1
}

$c = $el.Current
"root_name='$($c.Name)'"
"root_control_type=$($c.ControlType.ProgrammaticName)"
"root_automation_id='$($c.AutomationId)'"
"root_class='$($c.ClassName)'"
"root_is_keyboard_focusable=$($c.IsKeyboardFocusable)"
"root_is_enabled=$($c.IsEnabled)"
"root_is_offscreen=$($c.IsOffscreen)"
"root_bounding_rect=$($c.BoundingRectangle)"

$all = $el.FindAll(
    [System.Windows.Automation.TreeScope]::Descendants,
    [System.Windows.Automation.Condition]::TrueCondition
)
"descendants=$($all.Count)"
for ($i = 0; $i -lt $all.Count; $i++) {
    $d = $all.Item($i).Current
    "desc[$i] type=$($d.ControlType.ProgrammaticName) name='$($d.Name)' automation_id='$($d.AutomationId)' class='$($d.ClassName)' focusable=$($d.IsKeyboardFocusable)"
}

# What a screen reader needs from an editable field: does anything expose the
# Value or Text pattern?
$valuePattern = $null
$hasValue = $el.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$valuePattern)
"root_supports_value_pattern=$hasValue"
