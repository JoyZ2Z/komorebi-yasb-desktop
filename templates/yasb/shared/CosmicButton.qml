import QtQuick
import QtQuick.Controls
import Yasb.Bar

AbstractButton {
    id: button
    required property BarBase bar
    property color textColor: bar.theme.colors.text
    property color buttonColor: "transparent"
    implicitWidth: Math.max(25, caption.implicitWidth + 12)
    implicitHeight: 28
    hoverEnabled: true

    background: Rectangle {
        anchors.topMargin: 3
        anchors.bottomMargin: 3
        radius: 7
        color: button.hovered || button.visualFocus ? button.bar.theme.colors.hover : button.buttonColor
    }

    contentItem: Text {
        id: caption
        text: button.text
        textFormat: Text.PlainText
        color: button.enabled ? button.textColor : button.bar.theme.colors.textSecondary
        font: button.font
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
    }
}
