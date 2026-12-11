import QtQuick
import Yasb
import Yasb.Bar
import "../../shared"

CosmicButton {
    id: button
    text: "\ue713"
    Accessible.name: "Quick Settings"
    font.family: "Segoe Fluent Icons"
    font.pixelSize: 16
    onClicked: quick.run()

    TapHandler {
        acceptedButtons: Qt.RightButton
        onTapped: Qt.openUrlExternally("ms-settings:")
    }

    Process {
        id: quick
        command: ["@@PWSH@@", "-NoLogo", "-NoProfile", "-NonInteractive", "-File",
            Environment.value("YASB_CONFIG_HOME") + "/actions/Open-QuickSettings.ps1"]
        timeout: 6000
    }
}
