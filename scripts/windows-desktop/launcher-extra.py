"""Windows release acceptance for shell activation, output ACLs and session cleanup."""
import csv
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
from urllib.parse import unquote, urlparse
from zipfile import ZipFile

import psutil
import win32com.client
from pywinauto import Desktop
from launcher import Launcher, Job, type_selection


def wait_for(read, timeout=25):
    end = time.monotonic()+timeout
    while time.monotonic()<end:
        value = read()
        if value:
            return value
        time.sleep(.2)
    raise TimeoutError(f'Failed waiting for {read.__name__}')


def open_from_shell(exe):
    os.startfile(exe)
    win = Desktop(backend='uia').window(title='DataDuck',class_name='Tauri Window')
    win.child_window(control_type='Button',title_re='^Choose files').wait('visible enabled',timeout=35)
    pid = win.wrapper_object().process_id()
    process = psutil.Process(pid)
    assert Path(process.exe()).samefile(exe)
    Desktop(backend='win32').window(process=pid,class_name='Tauri Window',title='DataDuck').post_message(0x0010)
    process.wait(12)


def select_folder(app, path):
    dialog = app.picker('Change folder')
    type_selection(dialog,[path])
    dialog.wait_not('visible',timeout=15)
    app.button('Change folder').wait('visible enabled')


def check_external(pid, job):
    kernel = job.kernel
    from ctypes import byref
    from ctypes import wintypes
    kernel.OpenProcess.argtypes = [wintypes.DWORD,wintypes.BOOL,wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.IsProcessInJob.argtypes = [wintypes.HANDLE,wintypes.HANDLE,ctypes.POINTER(wintypes.BOOL)]
    h = kernel.OpenProcess(0x1000,False,pid)
    assert h
    try:
        member = wintypes.BOOL()
        assert kernel.IsProcessInJob(h,job.handle,byref(member)) and not member.value
    finally:
        kernel.CloseHandle(h)


def explorer_for(path):
    for item in win32com.client.Dispatch('Shell.Application').Windows():
        try:
            if Path(item.Document.Folder.Self.Path).samefile(path):
                return Desktop(backend='win32').window(handle=int(item.HWND)).process_id()
        except (AttributeError, OSError):
            pass


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        standalone = root/'standalone'
        standalone.mkdir()
        exe = standalone/'dataduck.exe'
        shutil.copyfile(sys.argv[1],exe)
        subprocess.run(['powershell','-NoProfile','-Command',
                        "New-NetFirewallRule -DisplayName DataDuckOffline -Program $env:TEST_EXE -Direction Outbound -Action Block -Profile Any | Out-Null"],
                       env={**os.environ,'TEST_EXE':str(exe.resolve())}, check=True)
        src = root/'sales.csv'
        src.write_text('Make,Price\nA,1\nB,2\n')
        open_from_shell(exe)
        print('Shell activation and exit passed',flush=True)
        app = Launcher(exe)
        job = Job(app.process.pid)
        try:
            assert job.scratch.is_dir()
            before = set(job.scratch.glob('dataduck-*'))
            denied = root/'readonly'
            denied.mkdir()
            sid = list(csv.reader([subprocess.check_output(['whoami','/user','/fo','csv','/nh'],text=True).strip()]))[0][1]
            subprocess.run(['icacls',denied,'/deny',f'*{sid}:(WD)'],check=True)
            try:
                app.pick([src])
                select_folder(app,denied)
                app.click('Create dashboard')
                app.text('Cannot write to').wait('visible',timeout=15)
                assert not (denied/'sales.html').exists()
            finally:
                subprocess.run(['icacls',denied,'/remove:d','*'+sid],check=True)
            print('Read-only folder failure preserved the selection',flush=True)
            select_folder(app,root)
            app.click('Create dashboard')
            app.button('Open dashboard').wait('visible enabled',timeout=15)
            assert (root/'sales.html').is_file()
            assert set(job.scratch.glob('dataduck-*'))-before
            app.click('Open dashboard')
            browser = Desktop(backend='win32').window(title_re='.*Dataset profile.*',visible_only=True)
            browser.wait('visible',timeout=25)
            check_external(browser.process_id(),job)
            print('Opened dashboard in external browser outside launcher job',flush=True)
            app.click('New report')
            app.button('Choose files').wait('visible enabled')
            assert set(job.scratch.glob('dataduck-*'))==before
            app.pick([src])
            app.enter('Dashboard name','second')
            app.click('Create dashboard')
            app.button('Open dashboard').wait('visible enabled',timeout=15)
            app.click('Create Power BI project')
            app.button('Open project').wait('visible enabled',timeout=20)
            assert (root/'secondBI/secondBI.pbip').is_file()
            assert set(job.scratch.glob('dataduck-*'))-before
            app.click('Show in folder')
            explorer_pid=wait_for(lambda:explorer_for(root/'secondBI'))
            check_external(explorer_pid,job)
            app.window.maximize()
            app.click('Clean data')
            workbook = root/'second-cleaned.xlsx'
            app.publish('Download Excel', root, workbook, 20)
            with ZipFile(workbook) as archive:
                assert archive.testzip() is None and 'xl/workbook.xml' in archive.namelist()
            app.click('Show cleaned file in folder')
            check_external(wait_for(lambda: explorer_for(root)), job)
            print(json.dumps(job.finish()),flush=True)
        except BaseException:
            for w in Desktop(backend='win32').windows():
                print('External desktop window', w.class_name(), repr(w.window_text()), flush=True)
            app.diagnostics()
            raise
        finally:
            app.close(strict=sys.exc_info()[0] is None)
        assert set(job.scratch.glob('dataduck-*'))==before
        assert workbook.is_file() and (root/'secondBI/secondBI.pbip').is_file()
        print('Repeated HTML, cleaned workbook after Power BI, scratch cleanup and external Explorer passed',flush=True)

if __name__=='__main__':
    import ctypes
    main()
