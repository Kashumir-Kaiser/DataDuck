"""Activate a named control on the visible Power BI report ribbon."""
import sys
from pywinauto import Desktop

report = Desktop(backend='uia').window(process=int(sys.argv[1]), title='PriceSmoke')
report.wait('visible enabled', timeout=60)
report.set_focus()
button = report.child_window(control_type='Button', title=sys.argv[2], found_index=0)
button.wait('visible enabled', timeout=30)
button.click_input()
