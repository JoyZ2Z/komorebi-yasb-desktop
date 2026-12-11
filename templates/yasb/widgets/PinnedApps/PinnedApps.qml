import QtQuick
import QtQuick.Controls
import Yasb.Bar

Item {
    id: apps
    required property BarBase bar

    implicitWidth: buttons.implicitWidth + 4
    implicitHeight: buttons.implicitHeight

    Rectangle {
        anchors.fill: buttons
        anchors.margins: -2
        radius: 9
        color: "#111213"
        border.color: apps.bar.theme.colors.border
        border.width: 1
    }

    Row {
        id: buttons
        anchors.centerIn: parent
        spacing: 2

        Repeater {
            model: @@PINNED_APPS@@
            delegate: AbstractButton {
                id: button
                required property var modelData
                width: 30
                height: 24
                hoverEnabled: true
                Accessible.name: modelData.name
                onClicked: Qt.openUrlExternally(Qt.resolvedUrl(modelData.shortcut))
                ToolTip.visible: hovered
                ToolTip.text: modelData.name
                ToolTip.delay: 600
                background: Rectangle {
                    radius: 4
                    color: button.hovered || button.visualFocus
                        ? Qt.alpha(apps.bar.theme.colors.text, 0.12) : "transparent"
                }
                contentItem: Item {
                    Image {
                        anchors.centerIn: parent
                        width: 16
                        height: 16
                        source: button.modelData.icon
                        fillMode: Image.PreserveAspectFit
                        mipmap: true
                        visible: button.modelData.icon.length > 0
                    }
                    Text {
                        anchors.centerIn: parent
                        visible: button.modelData.icon.length === 0
                        text: button.modelData.label
                        color: apps.bar.theme.colors.text
                    }
                }
            }
        }
    }
}
