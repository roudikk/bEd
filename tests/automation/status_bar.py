"""Status bar: shows the workspace, names the focused panel at its right,
and a setting that can't be saved is reported there instead of in a dialog."""
import os
import stat
import sys

from bed import Bed

with Bed() as bed:

    # Settings are saved in the global store; make it read-only so saving fails.
    # Windows ignores a folder's read-only flag, but won't replace a read-only file.
    global_dir = bed.config / "global"
    locked = global_dir / "settings.ron" if sys.platform == "win32" else global_dir
    mode = locked.stat().st_mode
    os.chmod(locked, stat.S_IRUSR | stat.S_IXUSR)
    try:
        bed.key("Primary+Comma")
        # The focused panel is named at the right of the bar.
        window = bed.status()["window"]
        for _ in range(100):
            named = [w for w in bed.find_all("Settings", role="Label") if w["rect"][1] > window["height"] - 40]
            if named:
                break
            bed.wait(5)
        assert named and named[0]["rect"][0] > window["width"] / 2, "the focused panel isn't named at the right"
        bed.click(bed.find(role="CheckBox"))
        for _ in range(100):
            if bed.exists(contains="Couldn't save settings"):
                break
            bed.wait(5)
        assert bed.exists(contains="Couldn't save settings"), "the failed save wasn't reported"
        assert not bed.exists(role="Dialog"), "it was a dialog"
        message = bed.find(contains="Couldn't save settings")
        assert message["rect"][1] > bed.find("Appearance")["rect"][1], "not along the bottom"
        bed.screenshot("status-bar-error")
    finally:
        os.chmod(locked, mode)
