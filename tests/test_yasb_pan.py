"""Run with the YASB build venv and a patched library.zip. No visible windows or desktop commands."""
import ctypes
from ctypes import wintypes
import os
from pathlib import Path
import sys

os.environ["QT_QPA_PLATFORM"] = "windows"
os.environ["QT_QUICK_BACKEND"] = "software"
from PyQt6.QtCore import QUrl, pyqtSignal
from PyQt6.QtGui import QGuiApplication
from PyQt6.QtQml import QQmlComponent, QQmlEngine
from PyQt6.QtQuick import QQuickWindow
from PyQt6.QtTest import QTest


def run(archive: Path) -> None:
    app = QGuiApplication([])
    sys.path.append(str(archive))
    from core.bar import appbar
    from core.bar.window import BarWindow

    assert str(archive) in appbar.__file__ and hasattr(BarWindow, "workspacePan")
    assert appbar.WM_PAN == ctypes.windll.user32.RegisterWindowMessageW("CosmicBar.WorkspacePan.v1")

    class Host(QQuickWindow):
        workspacePan = pyqtSignal(int, int)

    # Keep the real animation, event handler, slot geometry and timers. Substitute
    # only the theme and the workspace data source to avoid contacting Komorebi.
    path = Path(__file__).resolve().parents[1] / "templates/yasb/widgets/CosmicWorkspaces/CosmicWorkspaces.qml"
    source = "\n".join(line for line in path.read_text(encoding="utf8").splitlines()
                       if not line.startswith("import Yasb"))
    source = source.replace("required property BarBase bar", """property QtObject bar: QtObject {
        property bool vertical: false
        property string screenName: "test"
        property QtObject theme: QtObject {
            property bool dark: true
            property var colors: ({selected:"red", hover:"white", text:"white", textSecondary:"gray", border:"black"})
        }
    }""").replace("property Theme theme", "property QtObject theme")
    source = source.replace("KomorebiWorkspacesModel {", """QtObject {
        signal dataChanged()
        property bool connected: false
        property bool floatOverride: false
        property string screenName
        property var appIcons
        property int monitorIndex: 0
        property var workspaces: []
        function activateWorkspace(index) {}
    """)
    engine = QQmlEngine()
    component = QQmlComponent(engine)
    component.setData(source.encode(), QUrl.fromLocalFile(str(path)))
    assert component.isReady(), component.errorString()
    root = component.create()
    window = Host()
    hwnd = int(window.winId())
    manager = appbar.AppBarManager()
    manager.register_bar(hwnd, window)
    root.setParentItem(window.contentItem())
    root.setWidth(130)
    root.setHeight(28)
    model = root.property("model")

    def select(index):
        model.setProperty("workspaces", [dict(index=i, name=str(i), active=i == index, populated=True,
                                              icons=[], layer="Tiling") for i in range(7)])
        model.setProperty("connected", True)
        model.dataChanged.emit()

    post = ctypes.windll.user32.PostMessageW
    post.argtypes = (wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)

    def sample(route, value, expected):
        assert post(hwnd, appbar.WM_PAN, route, value)
        QTest.qWait(30)
        assert abs(root.property("pillIndex") - expected) < 1e-6, (route, value, root.property("pillIndex"))
        for item in root.childItems():
            item.ensurePolished()
        assert not window.isVisible() and root.implicitWidth() == 130, (window.isVisible(), root.implicitWidth())

    try:
        select(0)
        sample(1, 4800, .48)
        QTest.qWait(250)
        assert abs(root.property("pillIndex") - .48) < 1e-6
        sample(1, 1700, .17)
        sample(1, 10002, 0)  # Cancel
        sample(0, 5000, 6.5)  # First to last through the seam
        sample(0, 10001, 6)  # Commit before the state notification
        sample(12, 2000, 5.8)  # Next gesture overtakes the first snapshot
        select(6)
        assert abs(root.property("pillIndex") - 5.8) < 1e-6
        sample(12, 10002, 6)
        sample(13, 5000, 6.5)
        sample(13, 10001, 0)
        select(0)
        assert root.property("pillIndex") == 0
        sample(1, 10001, 1)
        QTest.qWait(850)
        assert root.property("pillIndex") == 0  # Missing acknowledgement
        sample(1, 3300, .33)
        model.setProperty("connected", False)
        model.dataChanged.emit()
        select(3)
        assert root.property("pillIndex") == 3
        print("PASS hidden appbar: follow, hold, reverse, wrap, interrupted commit, timeout, reconnect")
    finally:
        manager.unregister_bar(hwnd)
        root.setParentItem(None)
        window.destroy()
        app.processEvents()


if __name__ == "__main__":
    run(Path(sys.argv[1]).resolve())
