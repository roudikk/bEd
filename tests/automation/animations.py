"""Animations: its setting is in Settings under Appearance, and turned off
the cat goes (with the fades, the backdrop's motion and the rainbow caret);
turned back on, it comes back."""
from bed import Bed


def until(bed, check, what):
    for _ in range(300):
        if check():
            return
        bed.wait(5)
    bed.screenshot("animations-failed")
    raise AssertionError(f"never: {what}")


def toggle_beside(bed, label):
    """The toggle on the same row as `label`."""
    y = sum(bed.find(label)["rect"][1::2]) / 2
    toggles = bed.find_all(role="CheckBox")
    return min(toggles, key=lambda t: abs(sum(t["rect"][1::2]) / 2 - y))


with Bed(settings={"appearance.cat": True}) as bed:
    until(bed, lambda: bed.exists("The cat", visible=False), "the cat shows")
    bed.key("Primary+Comma")
    until(bed, lambda: bed.exists("Animations"), "Settings lists Animations")
    toggle = toggle_beside(bed, "Animations")
    assert toggle.get("toggled") == "True", f"Animations starts on: {toggle}"
    bed.screenshot("animations-setting")

    bed.click(toggle)
    until(bed, lambda: toggle_beside(bed, "Animations").get("toggled") == "False", "it turns off")
    until(bed, lambda: not bed.exists("The cat", visible=False), "the cat goes")
    bed.screenshot("animations-off")

    bed.click(toggle_beside(bed, "Animations"))
    until(bed, lambda: bed.exists("The cat", visible=False), "the cat comes back")
    print("ok: Animations is in Settings, and off takes the cat away")
