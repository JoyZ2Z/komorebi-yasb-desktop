import QtQuick
import QtQuick.Controls
import Yasb.Bar

Menu {
    id: menu
    required property BarBase bar
    popupType: Popup.Window
    padding: 5
    font.family: "Segoe UI Variable"
    font.pixelSize: 14
    palette.text: bar.theme.colors.text
    palette.windowText: bar.theme.colors.text
    palette.buttonText: bar.theme.colors.text
    palette.highlight: bar.theme.colors.card
    palette.highlightedText: bar.theme.colors.text

    background: Rectangle {
        radius: 8
        color: menu.bar.theme.menu.background
        border.color: menu.bar.theme.menu.border
    }
}
