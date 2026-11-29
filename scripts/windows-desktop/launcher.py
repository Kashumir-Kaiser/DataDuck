"""Exercise the shipped window, real Explorer picker and deferred project on Windows.

With --benchmark, run three interleaved v0.2.0/GUI measurements on a 4 GB
Windows machine. Each pass starts a new GUI from a directory containing only
the executable. CDP is enabled only in the test process environment.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import platform
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from ctypes import wintypes

import psutil
from playwright.sync_api import sync_playwright
from pywinauto import Desktop
from playwright.sync_api import expect

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import benchmark as workloads


class Job:
    """Read the kernel's aggregate limit/peak and sample private working sets."""
    def __init__(self, pid):
        self.kernel = ctypes.WinDLL('kernel32', use_last_error=True)
        self.kernel.OpenJobObjectW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
        self.kernel.OpenJobObjectW.restype = wintypes.HANDLE
        self.kernel.QueryInformationJobObject.argtypes = [
            wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)]
        self.kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        self.handle = self.kernel.OpenJobObjectW(4, False, rf'Local\DataDuck.GUI.{pid}')
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())
        self.running = threading.Event()
        self.peak_private_ws = 0
        self.kinds = set()
        self.problem = None
        self.worker = threading.Thread(target=self.sample, daemon=True)
        self.worker.start()

    def query(self, kind, size):
        buffer = ctypes.create_string_buffer(size)
        if not self.kernel.QueryInformationJobObject(self.handle, kind, buffer, size, None):
            raise ctypes.WinError(ctypes.get_last_error())
        return buffer.raw

    def sample(self):
        try:
            while not self.running.is_set():
                buffer = self.query(3, 65536)  # JOBOBJECT_BASIC_PROCESS_ID_LIST, x64
                count = int.from_bytes(buffer[4:8], 'little')
                private = 0
                for i in range(count):
                    pid = int.from_bytes(buffer[8+8*i:16+8*i], 'little')
                    try:
                        process = psutil.Process(pid)
                        private += process.memory_full_info().uss
                        if process.name().lower() == 'msedgewebview2.exe':
                            flags = [v[7:] for v in process.cmdline() if v.startswith('--type=')]
                            self.kinds.add(flags[0] if flags else 'browser')
                    except psutil.NoSuchProcess:
                        continue
                self.peak_private_ws = max(self.peak_private_ws, private)
                self.running.wait(.25)
        except Exception as error:
            self.problem = error

    def finish(self):
        self.running.set()
        self.worker.join()
        try:
            if self.problem:
                raise self.problem
            data = self.query(9, 144)  # JOBOBJECT_EXTENDED_LIMIT_INFORMATION, x64
            limit = int.from_bytes(data[120:128], 'little')
            peak = int.from_bytes(data[136:144], 'little')
            assert limit == 1_000_000_000 and 0 < peak <= limit, (limit, peak)
            assert {'browser','renderer','gpu-process','utility'} <= self.kinds, self.kinds
            return dict(peak_aggregate_commit=peak, job_limit_bytes=limit,
                        sampled_peak_simultaneous_private_working_set=self.peak_private_ws,
                        webview2_process_kinds=sorted(self.kinds))
        finally:
            self.kernel.CloseHandle(self.handle)


def open_page(playwright, exe):
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        port = sock.getsockname()[1]
    start = time.perf_counter()
    env = dict(os.environ, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=f'--remote-debugging-port={port}')
    child = subprocess.Popen([exe], cwd=exe.parent, env=env)
    deadline = time.monotonic() + 65
    try:
        while time.monotonic() < deadline:
            assert child.poll() is None, f'Launcher exited {child.returncode}'
            try:
                with socket.create_connection(('127.0.0.1',port), timeout=.3):
                    break
            except OSError:
                time.sleep(.1)
        browser = playwright.chromium.connect_over_cdp(f'http://127.0.0.1:{port}',timeout=15000)
        context = browser.contexts[0]
        page = context.pages[0] if context.pages else context.wait_for_event('page')
        page.locator('#choose').wait_for(timeout=30000)
        return child, page, time.perf_counter()-start
    except BaseException:
        print('Launcher PID',child.pid,'exit',child.poll(),flush=True)
        for window in Desktop(backend='win32').windows(process=child.pid,visible_only=False):
            print('Window',window.class_name(),repr(window.window_text()),flush=True)
            for control in window.descendants()[:25]:
                print('Control',control.class_name(),repr(control.window_text()[:500]),flush=True)
        print('WebView2 children',[(p.pid,p.name()) for p in psutil.Process(child.pid).children(recursive=True)] if child.poll() is None else [],flush=True)
        child.kill()
        raise


def picker(page, pid, button):
    page.locator('#'+button).click()
    dialog = Desktop(backend='win32').window(process=pid, class_name='#32770', title_re='Open|Select Folder|Browse For Folder')
    dialog.wait('visible', timeout=15)
    return dialog


def type_selection(dialog, files):
    edit = dialog.child_window(class_name='Edit', found_index=0)
    value = ' '.join(f'"{path}"' for path in files) if len(files) > 1 else str(files[0])
    edit.set_edit_text(value)
    dialog.post_message(0x0111, 1, 0)  # WM_COMMAND, IDOK


def pick(page, pid, files):
    button = 'add' if page.locator('#selection').is_visible() else 'choose'
    dialog = picker(page, pid, button)
    type_selection(dialog, files)
    dialog.wait_not('visible',timeout=30)
    page.locator('#add:enabled').wait_for()


def verify_picker(page, pid, work):
    folder = work / 'picker'
    folder.mkdir()
    other = folder/'second'
    other.mkdir()
    good = folder/'giá.v2.XLSX'
    other_csv = other/'later.csv'
    good.touch()  # the picker never validates workbook contents
    other_csv.write_text('Make,Price\nA,2\n')
    bad = [folder/'typed.docx', folder/'~$locked.xlsx']
    for path in bad:
        path.touch()
    dialog = picker(page,pid,'choose')
    for path in bad:
        type_selection(dialog,[path])
        alert = Desktop(backend='win32').window(process=pid,title='DataDuck',class_name='#32770')
        alert.wait('visible')
        alert.child_window(control_id=1).click()
        dialog.wait('visible')
    type_selection(dialog,[good])
    page.locator('#add:enabled').wait_for()
    assert page.locator('#name').input_value() == 'giá.v2.html'
    page.locator('#name').fill('custom.HTML')
    pick(page,pid,[good])
    pick(page,pid,[other_csv])
    assert page.locator('#count').inner_text() == '2 files selected'
    assert page.locator('#name').input_value() == 'custom.HTML'
    peer = other/'second.tsv'
    peer.write_text('Make\tPrice\nB\t3\n')
    pick(page,pid,[other_csv,peer])
    assert page.locator('#count').inner_text() == '3 files selected'
    dialog = picker(page,pid,'add')
    dialog.child_window(control_id=2).click()
    page.locator('#add:enabled').wait_for()
    assert page.locator('#count').inner_text() == '3 files selected'
    (folder/'custom.HTML').touch()
    page.locator('#name').fill('')
    page.locator('#name').fill('custom.HTML')
    expect(page.locator('#nameError')).to_contain_text('already exists')
    page.locator('#clear').click()
    page.locator('#choose:enabled').wait_for()


def gui_run(playwright, exe, inputs, expected, case, move_input=False, desktop_fixture=None):
    child,page,startup = open_page(playwright,exe)
    job = None
    try:
        job = Job(child.pid)
        if move_input:
            verify_picker(page,child.pid,inputs.parent)
        files = [desktop_fixture] if desktop_fixture else sorted(inputs.iterdir())
        pick(page,child.pid,files)
        page.locator('#name').fill('Prices')
        page.locator('#create:enabled').wait_for()
        start = time.perf_counter()
        page.locator('#create').click()
        page.locator('#result').wait_for(timeout=3*60*60*1000 if case else 45000)
        html_time = time.perf_counter()-start
        assert page.locator('#totals').inner_text().startswith(f'{expected:,} accepted rows')
        html = inputs/'Prices.html'
        assert html.is_file()
        if case:
            assert not workloads.verify_report(html,case,expected), 'HTML counts failed'
        if move_input:
            files[0].rename(files[0].with_suffix('.moved'))
            (inputs/'PricesBI').mkdir()
            page.locator('#createProject').click()
            expect(page.locator('#projectError')).to_contain_text('already exists')
            assert html.is_file()
            (inputs/'PricesBI').rmdir()
        project_name = 'PriceSmoke' if desktop_fixture else 'PricesBI'
        page.locator('#projectName').fill(project_name)
        start = time.perf_counter()
        page.locator('#createProject').click()
        page.locator('#openProject').wait_for(timeout=3*60*60*1000 if case else 45000)
        project_time = time.perf_counter()-start
        assert (inputs/project_name/(project_name+'.pbip')).is_file()
        scratch = page.evaluate('published.peak_scratch_bytes')
        assert scratch > 0
        page.locator('#newReport').click()
        page.locator('#choose:enabled').wait_for()
        metrics = job.finish()
        job = None
        # WM_CLOSE exercises the normal close handler and the OS process exit.
        Desktop(backend='win32').window(process=child.pid,title='DataDuck',visible_only=True).close()
        child.wait(timeout=15)
        assert child.returncode == 0
        return dict(startup_seconds=startup,html_seconds=html_time,powerbi_seconds=project_time,
                    peak_scratch_bytes=scratch,**metrics)
    finally:
        if job and job.handle:
            job.running.set()
            job.worker.join()
        if child.poll() is None:
            child.terminate()
            child.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exe',required=True,type=Path)
    parser.add_argument('--output',required=True,type=Path)
    parser.add_argument('--benchmark',action='store_true')
    parser.add_argument('--baseline',type=Path)
    parser.add_argument('--desktop-fixture',type=Path,help='The 16-row sales fixture from the Desktop save/reopen check.')
    parser.add_argument('--work-dir',type=Path)
    args = parser.parse_args()
    if args.benchmark:
        if not args.baseline or not args.baseline.is_file():
            parser.error('Full runs require the released v0.2.0 --baseline executable.')
        if not 3.5*2**30 < psutil.virtual_memory().total <= 4*2**30:
            parser.error('Run the benchmark inside the fixed-memory 4 GB Windows guest.')
    results = dict(platform=platform.platform(),physical_memory=psutil.virtual_memory().total,runs=[],medians={})
    with tempfile.TemporaryDirectory(dir=args.work_dir) as temp, sync_playwright() as playwright:
        root = Path(temp)
        bin_dir = root/'standalone'
        bin_dir.mkdir()
        exe = bin_dir/'dataduck.exe'
        shutil.copyfile(args.exe,exe)
        print('Testing an empty-folder executable', flush=True)
        if args.desktop_fixture:
            src = args.desktop_fixture.resolve()
            results['runs'].append(gui_run(playwright,exe,src.parent,16,None,desktop_fixture=src))
        elif not args.benchmark:
            inputs = root/'inputs'
            inputs.mkdir()
            (inputs/'January.csv').write_text('Make,Price\nAlpha,2\nBeta,4\nGamma,6\n')
            results['runs'].append(gui_run(playwright,exe,inputs,3,None,move_input=True))
        else:
            for case in ('csv','xlsx','many','sparse'):
                with tempfile.TemporaryDirectory(dir=root) as run:
                    inputs = Path(run)
                    rows = (workloads.generate_xlsx(inputs,case,workloads.FULL_BYTES,False,sparse_columns=8192)
                            if case in ('xlsx','sparse') else workloads.generate_csv(inputs,case,workloads.FULL_BYTES,False))
                    physical, expanded = workloads.input_sizes(inputs)
                    records = []
                    for repeat in range(3):
                        row = dict(case=case,repeat=repeat+1,input_bytes=physical,expanded_bytes=expanded)
                        for mode in (('gui','baseline') if repeat%2 else ('baseline','gui')):
                            if mode=='gui':
                                row.update(gui_run(playwright,exe,inputs,rows,case))
                                (inputs/'Prices.html').unlink()
                                shutil.rmtree(inputs/'PricesBI')
                            else:
                                html = root/'baseline.html'
                                start = time.perf_counter()
                                subprocess.run([args.baseline.resolve(),'build',inputs,'-o',html],check=True)
                                row['baseline_html_seconds'] = time.perf_counter()-start
                                html.unlink()
                        results['runs'].append(row)
                        records.append(row)
                    medians = {k:statistics.median(r[k] for r in records)
                               for k in ['startup_seconds','html_seconds','powerbi_seconds','baseline_html_seconds',
                                         'peak_aggregate_commit','sampled_peak_simultaneous_private_working_set','peak_scratch_bytes']}
                    medians['html_ratio'] = medians['html_seconds']/medians['baseline_html_seconds']
                    results['medians'][case] = medians
                    args.output.write_text(json.dumps(results,indent=2))
    args.output.write_text(json.dumps(results,indent=2))
    print(json.dumps(results,indent=2))


if __name__ == '__main__':
    main()
