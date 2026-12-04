"""Exercise bounded selection and valid long generated names on the tested EXE."""
from pathlib import Path
import subprocess
import sys
import tempfile
import win32clipboard
import win32con
from pywinauto.keyboard import send_keys
from pywinauto.timings import wait_until

from launcher import Launcher


def run(exe, dest):
    a = dest / 'a'
    b = dest / 'b'
    a.mkdir()
    b.mkdir()
    for i in range(1000):
        path = (a if i % 2 == 0 else b) / f'{i:03}.csv'
        path.write_text(f'Make,Price\nTest,{i}\n')
    app = Launcher(exe)
    try:
        # Short absolute paths stay below Explorer's 260-character typed-name
        # buffer. Every batch is accepted via a real combined-filter dialog.
        for folder in (b, a):
            files = sorted(folder.glob('*.csv'),reverse=True)
            for start in range(0, len(files), 15):
                picked = files[start:start+15]
                app.pick(picked)
        app.text('1,000 files selected').wait('visible',timeout=20)
        expected_preview = '000.csv · 001.csv · 002.csv …'
        app.text(expected_preview).wait('visible',timeout=10)
        assert app.edit('Dashboard name').get_value() == '000 + 999 more.html'
        elements = len(app.window.descendants())
        assert elements < 75, f'Unexpected accessibility tree size: {elements}'
        print(f'Explorer accumulated 1,000 unique files in 68 batches across two folders. Stable output name, three preview names, {elements} UIA elements.',flush=True)

        stem = 'a'*237+'\U0001f986'+'b'*8
        html = a/(stem+'.HTML')
        edit = app.edit('Dashboard name')
        edit.wait('visible enabled')
        edit.click_input()
        win32clipboard.OpenClipboard()
        try:
            win32clipboard.EmptyClipboard()
            win32clipboard.SetClipboardData(win32con.CF_UNICODETEXT, html.name)
        finally:
            win32clipboard.CloseClipboard()
        send_keys('^a^v')
        wait_until(15, .1, lambda: app.edit('Dashboard name').get_value() == html.name)

        app.publish('Create dashboard',a,html,240)
        app.button('Open dashboard').wait('visible enabled',timeout=20)
        app.text('1,000 accepted rows').wait('visible')
        expected = 'a'*237+'\U0001f986'+'BI'
        project = app.edit('Power BI project folder').get_value()
        assert project == expected, (len(project), len(expected))
        model_component = project+'.SemanticModel'
        assert len(model_component.encode('utf-16-le'))//2 == 255
        pbip = a/project/(project+'.pbip')
        app.publish('Create Power BI project',a,pbip,240)
        assert pbip.is_file() and (a/project/model_component).is_dir()
        # UIA's default child_window search filters off-screen elements. Using
        # the same keyboard navigation as the user also scrolls the control into view.
        app.window.set_focus()
        def project_focused():
            for button in app.window.descendants(control_type='Button'):
                if button.element_info.automation_id == 'openProject' and button.element_info.element.CurrentHasKeyboardFocus:
                    return button.is_enabled()
            return False
        for _ in range(12):
            send_keys('{TAB}', pause=.15)
            if project_focused():
                break
        assert project_focused(), 'Keyboard navigation did not focus the enabled Open project button'
        print('Published long uppercase-HTML name and generated sibling project with a 255-UTF-16-unit SemanticModel folder, preserving the supplementary character; verified PBIP and semantic model.',flush=True)
    except BaseException:
        app.diagnostics()
        raise
    finally:
        app.close(strict=sys.exc_info()[0] is None)


def main():
    exe = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory() as root:
        # Limit the typed lengths passed into the native picker.
        drive = next(letter+':' for letter in 'RQPYZ' if not Path(letter+':/').exists())
        subprocess.run(['subst',drive,root],check=True)
        try:
            run(exe,Path(drive+'/'))
        finally:
            subprocess.run(['subst',drive,'/D'],check=True)


if __name__ == '__main__':
    main()
