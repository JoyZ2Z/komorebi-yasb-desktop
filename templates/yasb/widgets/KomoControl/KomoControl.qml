import QtQuick
import QtQuick.Controls
import Yasb
import Yasb.Bar
import "../../shared"

CosmicButton {
    id: button
    text: "󰘳"
    Accessible.name: "Komorebi control"
    readonly property string cli: "@@BIN@@/komorebic-no-console.exe"
    readonly property string desktopAction: "@@RUNTIME@@/bin/komorebi-window-action.exe"
    textColor: bar.theme.colors.selected
    font.family: "CaskaydiaCove NFP"
    font.pixelSize: 16
    onClicked: {
        if (!version.output && !version.running)
            version.run()
        menu.popup(0, height + 5)
    }

    KomorebiWorkspacesModel { id: workspaces; screenName: button.bar.screenName }
    Process { id: version; command: [button.cli, "--version"]; timeout: 3000 }
    Process { id: action; timeout: 12000 }

    function run(program, args) {
        if (!action.running) {
            action.command = [program].concat(args)
            action.run()
        }
    }

    CosmicMenu {
        id: menu
        bar: button.bar
        width: 190
        MenuItem {
            text: "Start"
            enabled: !workspaces.connected && !action.running
            onTriggered: button.run(button.desktopAction, ["start"])
        }
        MenuItem {
            text: "Stop"
            enabled: workspaces.connected && !action.running
            onTriggered: button.run(button.desktopAction, ["stop"])
        }
        MenuItem {
            text: "Reload configuration"
            enabled: workspaces.connected && !action.running
            onTriggered: button.run(button.cli, ["replace-configuration", "@@KOMO_PROFILE@@/komorebi.json"])
        }
        MenuSeparator {}
        MenuItem { text: version.output || "Komorebi"; enabled: false }
    }
}

