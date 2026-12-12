"""Install the tracked desktop modules into the pinned YASB MSI payload."""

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


def patch_library(library: Path, patch_source: Path) -> None:
    with TemporaryDirectory(dir=library.parent) as root:
        tmp = Path(root)
        updated = tmp / "library.zip"
        replacements = {}
        with ZipFile(library) as original:
            entries = original.namelist()
            checksums = {entry.filename: entry.CRC for entry in original.infolist()}
            for module, target in MODULES.items():
                filename = f"core/services/{target}.pyc"
                previous = original.read(filename)
                if previous[:4] != importlib.util.MAGIC_NUMBER:
                    raise RuntimeError("The MSI payload has a different Python bytecode version.")
                output = tmp / f"{module}.pyc"
                py_compile.compile(
                    str(patch_source / f"{module}.py"),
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
    patch_library(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve())
