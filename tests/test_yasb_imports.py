"""Run in the pinned YASB build venv with -I -B and a staged library.zip."""

import importlib
from pathlib import Path
import sys
import time


def check(archive: Path, baseline: bool) -> None:
    sys.path.append(str(archive))
    start = time.perf_counter()
    cpu = time.process_time()
    import core.app.application
    from core import qml_types as q

    q.register_qml_types()
    wall_ms = (time.perf_counter() - start) * 1000
    cpu_ms = (time.process_time() - cpu) * 1000
    assert str(archive) in q.__file__, q.__file__
    assert (len(q.QML_TYPES), len(q.QML_SINGLETONS), len(q.QML_UNCREATABLE_TYPES)) == (43, 5, 9)
    count = len(sys.modules)
    imports = [
        ("quick_launch.search", "core.services.quick_launch.service", "QuickLaunchService"),
        ("launchpad.apps", "core.services.apps.service", "StartApps"),
        ("audio_visualizer.levels", "core.services.audio_visualizer.loopback", "AudioVisualizerCaptureService"),
        ("microphone.input", "core.services.microphone.service", "AudioInputService"),
        ("bluetooth.monitor", "core.services.bluetooth.bluetooth_managers", "BluetoothManager"),
        ("glazewm.client", "PyQt6.QtWebSockets", "QWebSocket"),
        ("obs.studio", "PyQt6.QtWebSockets", "QWebSocket"),
        ("windows_desktops.desktops", "core.services.windows_desktops.service",
         "SHELL_UNAVAILABLE ForegroundView WindowsDesktopService"),
    ]
    if not baseline:
        for _, dependency, _ in imports:
            assert dependency not in sys.modules, dependency
    for path, dependency, symbols in imports:
        widget = importlib.import_module("core.services." + path)
        assert str(archive) in widget.__file__, widget.__file__
        for symbol in symbols.split():
            value = getattr(widget, symbol)
            assert value is getattr(importlib.import_module(dependency), symbol), symbol
    print(count, round(wall_ms, 2), round(cpu_ms, 2))


if __name__ == "__main__":
    check(Path(sys.argv[1]).resolve(), "--baseline" in sys.argv)
