$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System.Runtime.InteropServices;
public static class YasbQuickSettingsKeys {
    [DllImport("user32.dll")]
    private static extern void keybd_event(byte key, byte scan, uint flags, System.UIntPtr extra);

    public static void Open() {
        const byte win = 0x5b, a = 0x41;
        const uint extended = 1, keyUp = 2;
        keybd_event(win, 0, extended, System.UIntPtr.Zero);
        try {
            keybd_event(a, 0, 0, System.UIntPtr.Zero);
            keybd_event(a, 0, keyUp, System.UIntPtr.Zero);
        } finally {
            keybd_event(win, 0, extended | keyUp, System.UIntPtr.Zero);
        }
    }
}
'@
[YasbQuickSettingsKeys]::Open()
