"""Install the tracked desktop modules into the pinned frozen YASB build."""

import hashlib
import importlib.util
import marshal
import os
from pathlib import Path
import py_compile
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

MODULES = {
    "event_listener": "komorebi/event_listener",
    "workspaces": "komorebi/workspaces",
    "systray_model": "systray/model",
}


# Keep all QML types registered. Defer just the imports used inside optional
# widget methods. Apply after freezing so cx_Freeze still packages every dependency.
SOURCE_SHA256 = "bc8cdaebfe00c8c8d66593124bf3e3b61bb21b7c6a7d1b78b8e367cd9ca6b8df"
DEFER = {
    "quick_launch/search": ("core.services.quick_launch.service",),
    "launchpad/apps": ("core.services.apps.service",),
    "audio_visualizer/levels": ("core.services.audio_visualizer.loopback",),
    "microphone/input": ("core.services.microphone.service",),
    "bluetooth/monitor": ("core.services.bluetooth.bluetooth_managers",),
    "glazewm/client": ("PyQt6.QtWebSockets",),
    "obs/studio": ("PyQt6.QtWebSockets",),
    "windows_desktops/desktops": ("core.services.windows_desktops.service",),
}


def deferred_sources(source_zip: Path):
    with source_zip.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != SOURCE_SHA256:
            raise ValueError("Unrecognized YASB source archive")
    with ZipFile(source_zip) as source:
        prefix = "yasb-6c57d5f04035bdf2ca7da714ce5ff43fac276882/src/core/services/"
        for target, modules in DEFER.items():
            text = source.read(prefix + target + ".py").decode("utf-8")
            for module in modules:
                line = f"\nfrom {module} import "
                if text.count(line) != 1:
                    raise ValueError(f"Import changed in {target}: {module}")
                text = text.replace(line, f"\nlazy from {module} import ")
            yield "services/" + target, text

        # Reuse the existing Qt native event filter and only notify the bar
        # targeted by the WM. No global input hook or per-frame state queries.
        bar = prefix.removesuffix("services/") + "bar/"
        appbar = source.read(bar + "appbar.py").decode("utf-8")
        window = source.read(bar + "window.py").decode("utf-8")
        marker = 'WM_TASKBARCREATED = RegisterWindowMessage("TaskbarCreated")'
        branch = "                if msg.message == WM_TASKBARCREATED:"
        signal = "    cli_requested = pyqtSignal(str, str)"
        if appbar.count(marker) != 1 or appbar.count(branch) != 1 or window.count(signal) != 1:
            raise ValueError("Unexpected YASB appbar event contract")
        appbar = appbar.replace(marker, marker + '\nWM_PAN = RegisterWindowMessage("CosmicBar.WorkspacePan.v1")')
        appbar = appbar.replace(branch, """                if WM_PAN and msg.message == WM_PAN:
                    bar = self._bars.get(msg.hwnd)
                    if bar is not None and 0 <= msg.wParam <= 65535 and 0 <= msg.lParam <= 10002:
                        bar.workspacePan.emit(msg.wParam, msg.lParam)
                elif msg.message == WM_TASKBARCREATED:""")
        yield "bar/appbar", appbar
        yield "bar/window", window.replace(signal, signal + "\n    workspacePan = pyqtSignal(int, int)")


def patch_library(library: Path, patch_source: Path, source_zip: Path | None = None) -> None:
    with TemporaryDirectory(dir=library.parent) as root:
        tmp = Path(root)
        updated = tmp / "library.zip"
        replacements = {}
        with ZipFile(library) as original:
            entries = original.namelist()
            checksums = {entry.filename: entry.CRC for entry in original.infolist()}
            sources = {"services/" + target: patch_source / f"{module}.py" for module, target in MODULES.items()}
            if source_zip is not None:
                for target, text in deferred_sources(source_zip):
                    filename = tmp / (target.replace("/", "_") + ".py")
                    filename.write_text(text, encoding="utf-8", newline="\n")
                    sources[target] = filename
            for target, source_path in sources.items():
                filename = f"core/{target}.pyc"
                previous = original.read(filename)
                if previous[:4] != importlib.util.MAGIC_NUMBER:
                    raise RuntimeError("The frozen YASB build has a different Python bytecode version.")
                output = tmp / (target.replace("/", "_") + ".pyc")
                py_compile.compile(
                    str(source_path),
                    cfile=str(output),
                    dfile=marshal.loads(previous[16:]).co_filename,
                    doraise=True,
                    optimize=1,
                    invalidation_mode=py_compile.PycInvalidationMode.UNCHECKED_HASH,
                )
                replacements[filename] = output.read_bytes()

            with ZipFile(updated, "w") as archive:
                archive.comment = original.comment
                for entry in original.infolist():
                    data = replacements.get(entry.filename)
                    archive.writestr(entry, original.read(entry) if data is None else data)

        with ZipFile(updated) as archive:
            if archive.testzip() is not None or archive.namelist() != entries:
                raise RuntimeError("The patched YASB archive failed its integrity check.")
            changed = {entry.filename for entry in archive.infolist() if entry.CRC != checksums[entry.filename]}
            if not changed.issubset(replacements) or any(
                archive.read(name) != payload for name, payload in replacements.items()
            ):
                raise RuntimeError("Unexpected files changed in the YASB archive.")

        os.replace(updated, library)


if __name__ == "__main__":
    patch_library(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(sys.argv[3]) if len(sys.argv) > 3 else None)
