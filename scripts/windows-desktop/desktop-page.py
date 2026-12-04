"""Rename or verify a report page in a specific live Power BI Desktop process."""
import sys
import time

from pywinauto import Desktop, keyboard


def page_tab(window, caption):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        bounds = window.rectangle()
        candidates = []
        for control in window.descendants():
            name = control.element_info.name.strip()
            if name != caption and not name.startswith(caption + " "):
                continue
            rect = control.rectangle()
            if rect.width() > 0 and rect.height() > 0 and rect.top > bounds.mid_point().y:
                candidates.append((rect.bottom, control))
        if candidates:
            # The fields pane can also contain a table named like the page.
            return max(candidates, key=lambda item: item[0])[1]
        time.sleep(0.5)
    names = [(c.element_info.control_type, c.element_info.name) for c in window.descendants()
             if c.rectangle().top > window.rectangle().mid_point().y and c.element_info.name]
    raise RuntimeError(f"Missing page tab {caption!r}. Visible controls: {names}")


window = Desktop(backend="uia").window(process=int(sys.argv[1]), title="PriceSmoke")
window.wait("visible enabled", timeout=60)
window.set_focus()
tab = page_tab(window, sys.argv[2])
if len(sys.argv) == 4:
    tab.double_click_input()
    keyboard.send_keys("^a")
    keyboard.send_keys(sys.argv[3], with_spaces=True)
    keyboard.send_keys("{ENTER}")
    page_tab(window, sys.argv[3])
