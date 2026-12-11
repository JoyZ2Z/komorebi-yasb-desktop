$portableTouchpadKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\PrecisionTouchPad'

function Get-PortableTouchpadSettings {
    param([string[]] $Names)
    $settings = Get-ItemProperty -LiteralPath $portableTouchpadKey -ErrorAction SilentlyContinue
    $values = [ordered]@{}
    foreach ($name in $Names) {
        $values[$name] = if ($settings) { $settings.PSObject.Properties[$name]?.Value } else { $null }
    }
    $values
}

function Set-PortableTouchpadSettings {
    param([System.Collections.IDictionary] $Values)
    if (!(Test-Path -LiteralPath $portableTouchpadKey)) { $null = New-Item -Path $portableTouchpadKey }
    foreach ($name in ($Values.Keys | Sort-Object { [int]($_ -like '*SlideEnabled') })) {
        if ($name -notmatch '^(Three|Four)Finger(SlideEnabled|TapEnabled|(Up|Down|Left|Right)(KeyParams)?|TapKeyParams)$') {
            throw "Unexpected touchpad setting $name."
        }
        $value = $Values[$name]
        if ($null -eq $value) {
            Remove-ItemProperty -LiteralPath $portableTouchpadKey -Name $name -ErrorAction SilentlyContinue
        } else {
            $null = New-ItemProperty -LiteralPath $portableTouchpadKey -Name $name -Value ([int]$value) -PropertyType DWord -Force
        }
    }
    if (!('PortableDesktop.TouchpadNotification' -as [type])) {
        Add-Type -Namespace PortableDesktop -Name TouchpadNotification -MemberDefinition @'
        [System.Runtime.InteropServices.DllImport("user32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode)]
        public static extern bool SendNotifyMessage(System.IntPtr handle, uint message, System.IntPtr wParam, string section);
'@
    }
    $null = [PortableDesktop.TouchpadNotification]::SendNotifyMessage([IntPtr]0xffff,0x001a,[IntPtr]::Zero,'PrecisionTouchPad')
}
