import QtQuick
import Yasb.Themes

Theme {
    colors {
        background: "#20202b"
        text: "#cdd6f4"
        textSecondary: "#7f849c"
        border: "#45475a"
        divider: Qt.alpha("#7f849c", 0.25)
        selected: "#b4befe"
        accent: "#94e2d5"
        success: "#94e2d5"
        hover: Qt.alpha("#cdd6f4", 0.12)
        card: "#282936"
        cardBorder: "#45475a"
    }
    bar {
        background: Qt.alpha(colors.background, 0.60)
        font.family: "Segoe UI Variable"
        font.pixelSize: 15
        font.weight: Font.DemiBold
        iconFont.pixelSize: 16
    }
    popup {
        background: Qt.alpha(colors.background, 0.8)
        border: colors.border
        font.family: "Segoe UI Variable"
    }
    menu {
        background: "#20202b"
        border: colors.border
        font.family: "Segoe UI Variable"
    }
}
