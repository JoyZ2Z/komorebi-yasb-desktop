pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQml.Models
import Yasb
import Yasb.Bar
import "../../shared"

CosmicButton {
    id: button
    readonly property string cli: "@@BIN@@/komorebic-no-console.exe"
    readonly property var workspace: workspaces.workspaces.find(item => item.active)
    readonly property var layouts: [
        { short: "BSP", name: "Bsp", type: "bsp" },
        { short: "COL", name: "Columns", type: "columns" },
        { short: "ROW", name: "Rows", type: "rows" },
        { short: "GRID", name: "Grid", type: "grid" },
        { short: "SCR", name: "Scrolling", type: "scrolling" },
        { short: "VST", name: "Vertical Stack", type: "vertical-stack" },
        { short: "HST", name: "Horizontal Stack", type: "horizontal-stack" },
        { short: "RVS", name: "Right Main Vertical Stack", type: "right-main-vertical-stack" }
    ]
    readonly property var toggles: [
        { short: "TILE", name: "Toggle Tiling", command: "toggle-tiling" },
        { short: "MONO", name: "Toggle Monocle", command: "toggle-monocle" },
        { short: "PAUSE", name: "Toggle Pause", command: "toggle-pause" }
    ]

    visible: workspaces.connected && workspace !== undefined
    implicitWidth: visible ? Math.max(36, contentItem.implicitWidth + 14) : 0
    textColor: bar.theme.colors.success
    font.pixelSize: 14
    font.weight: Font.DemiBold
    text: {
        if (!workspace)
            return ""
        if (workspaces.paused)
            return "PAUSE"
        if (!workspace.tile)
            return "FLOAT"
        if (workspace.maximized)
            return "MAX"
        if (workspace.monocle)
            return "MONO"
        const key = workspace.layout.toLowerCase()
        return layouts.find(item => item.type.replace(/-/g, "") === key)?.short || workspace.layout
    }
    Accessible.name: "Komorebi layout " + text
    onClicked: menu.popup(0, height + 5)
    TapHandler {
        acceptedButtons: Qt.MiddleButton | Qt.RightButton
        onTapped: button.clicked()
    }

    KomorebiWorkspacesModel {
        id: workspaces
        screenName: button.bar.screenName
    }

    Process { id: action; timeout: 4000 }
    Component.onCompleted: Qt.callLater(() => console.info("Cosmic layout menu ready: " + menu.count + " entries"))

    CosmicMenu {
        id: menu
        bar: button.bar
        width: 245

        Instantiator {
            model: button.layouts
            onObjectAdded: (index, item) => menu.insertItem(index, item)
            onObjectRemoved: (index, item) => menu.removeItem(item)

            delegate: MenuItem {
                required property var modelData
                text: modelData.short + "    " + modelData.name
                onTriggered: {
                    if (!button.workspace || workspaces.monitorIndex < 0 || action.running)
                        return
                    action.command = [button.cli, "workspace-layout", String(workspaces.monitorIndex),
                        String(button.workspace.index), modelData.type]
                    action.run()
                }
            }
        }

        MenuSeparator {}

        Instantiator {
            model: button.toggles
            onObjectAdded: (index, item) => menu.addItem(item)
            onObjectRemoved: (index, item) => menu.removeItem(item)

            delegate: MenuItem {
                required property var modelData
                text: modelData.short + "    " + modelData.name
                onTriggered: {
                    if (action.running)
                        return
                    action.command = [button.cli, modelData.command]
                    action.run()
                }
            }
        }
    }
}

