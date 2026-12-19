"""Exercise the shipped window, real Explorer picker and deferred project on Windows.

With --benchmark, run three interleaved v0.2.0/GUI measurements on a 4 GB
Windows machine. Each pass starts a new GUI from a directory containing only
the executable. Windows UI Automation drives the visible launcher controls.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, TimeoutError as FutureTimeout
from contextlib import contextmanager
import csv
import ctypes
import json
import mmap
import os
from pathlib import Path
import platform
import shutil
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from ctypes import wintypes

import psutil
import win32con
import win32event
import win32file
from pywinauto import Desktop

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import benchmark as workloads


class MemoryCounters(ctypes.Structure):
    # PROCESS_MEMORY_COUNTERS_EX2 (Windows 10 build 19041 and later).
    _fields_ = [('cb', wintypes.DWORD), ('page_faults', wintypes.DWORD)] + [
        (key, ctypes.c_size_t) for key in ('peak_ws', 'working_set', 'peak_paged',
            'paged', 'peak_nonpaged', 'nonpaged', 'pagefile', 'peak_pagefile',
            'private_commit', 'private_ws')] + [('shared_commit', ctypes.c_uint64)]


@contextmanager
def publication_timer(directory, target):
    """Time a file or complete project atomically published into directory."""
    if target.exists():
        raise FileExistsError(target)
    stop = win32event.CreateEvent(None, True, False, None)
    filters = win32con.FILE_NOTIFY_CHANGE_FILE_NAME | win32con.FILE_NOTIFY_CHANGE_DIR_NAME
    change = win32file.FindFirstChangeNotification(str(directory), False, filters)
    ready = threading.Event()

    def observe():
        ready.set()
        while win32event.WaitForMultipleObjects((stop, change), False, win32event.INFINITE) == win32event.WAIT_OBJECT_0 + 1:
            # Rearm before checking so publication during an unrelated rename cannot be lost.
            win32file.FindNextChangeNotification(change)
            if target.is_file():
                return time.perf_counter()

    try:
        with ThreadPoolExecutor(max_workers=1) as pool:
            published = pool.submit(observe)
            ready.wait()

            def elapsed(process, timeout):
                # Liveness checks do not determine the measured timestamp. The
                # observer timestamps publication even if UI Automation is still returning.
                while True:
                    remaining = start + timeout - time.perf_counter()
                    try:
                        return published.result(timeout=max(0, min(1, remaining))) - start
                    except FutureTimeout:
                        if process.poll() is not None and not target.is_file():
                            raise RuntimeError(f'Process exited before publishing {target}') from None
                        if remaining <= 0:
                            raise TimeoutError(f'Publication deadline expired for {target}') from None

            try:
                start = time.perf_counter()
                yield elapsed
            finally:
                win32event.SetEvent(stop)
    finally:
        win32file.FindCloseChangeNotification(change)


def baseline_html_time(command, target):
    with publication_timer(target.parent, target) as elapsed:
        process = subprocess.Popen(command)
        try:
            seconds = elapsed(process, 3*60*60)
            if process.wait(timeout=60):
                raise subprocess.CalledProcessError(process.returncode, command)
            return seconds
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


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
        self.kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        self.kernel.OpenProcess.restype = wintypes.HANDLE
        self.memory = ctypes.WinDLL('psapi', use_last_error=True).GetProcessMemoryInfo
        self.memory.argtypes = [wintypes.HANDLE, ctypes.POINTER(MemoryCounters), wintypes.DWORD]
        self.running = threading.Event()
        self.peak_private_ws = 0
        self.kinds = set()
        self.scratch = Path(os.environ['LOCALAPPDATA'])/'com.kashumirkaiser.dataduck'/'sessions'
        self.problem = None
        self.worker = threading.Thread(target=self.sample, daemon=True)
        self.worker.start()

    def query(self, kind, size):
        buffer = ctypes.create_string_buffer(size)
        if not self.kernel.QueryInformationJobObject(self.handle, kind, buffer, size, None):
            raise ctypes.WinError(ctypes.get_last_error())
        return buffer.raw

    def sample(self):
        seen = set()
        try:
            while not self.running.is_set():
                buffer = self.query(3, 65536)  # JOBOBJECT_BASIC_PROCESS_ID_LIST, x64
                count = int.from_bytes(buffer[4:8], 'little')
                private = 0
                for i in range(count):
                    pid = int.from_bytes(buffer[8+8*i:16+8*i], 'little')
                    try:
                        handle = self.kernel.OpenProcess(0x0410, False, pid)
                        if not handle:
                            if not psutil.pid_exists(pid):
                                continue
                            raise ctypes.WinError(ctypes.get_last_error())
                        try:
                            counters = MemoryCounters()
                            counters.cb = ctypes.sizeof(counters)
                            if not self.memory(handle, ctypes.byref(counters), counters.cb):
                                if not psutil.pid_exists(pid):
                                    continue
                                raise ctypes.WinError(ctypes.get_last_error())
                            private += counters.private_ws
                        finally:
                            self.kernel.CloseHandle(handle)
                        if pid not in seen:
                            process = psutil.Process(pid)
                            if process.name().lower() == 'msedgewebview2.exe':
                                flags = [v[7:] for v in process.cmdline() if v.startswith('--type=')]
                                self.kinds.add(flags[0] if flags else 'browser')
                            seen.add(pid)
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
            requested = 1_000_000_000
            assert limit == requested - requested % mmap.PAGESIZE and 0 < peak <= limit, (limit, peak)
            assert {'browser','renderer','gpu-process','utility'} <= self.kinds, self.kinds
            return dict(peak_aggregate_commit=peak, job_limit_bytes=limit, requested_limit_bytes=requested,
                        sampled_peak_simultaneous_private_working_set=self.peak_private_ws,
                        webview2_process_kinds=sorted(self.kinds))
        finally:
            self.kernel.CloseHandle(self.handle)
            self.handle = None


class Launcher:
    """Drive the release executable through the same accessibility controls as a user."""
    def __init__(self, exe):
        self.log = tempfile.TemporaryFile()
        start = time.perf_counter()
        self.process = subprocess.Popen([exe], cwd=exe.parent, stdout=self.log, stderr=self.log)
        self.window = Desktop(backend='uia').window(process=self.process.pid, title='DataDuck', class_name='Tauri Window')
        try:
            self.button('Choose files').wait('visible enabled', timeout=40)
        except BaseException:
            self.diagnostics()
            self.close()
            raise
        self.startup = time.perf_counter()-start

    def diagnostics(self):
        for w in Desktop(backend='win32').windows(process=self.process.pid, visible_only=True):
            print('Window', w.class_name(), repr(w.window_text()), flush=True)
            for c in w.descendants()[:25]:
                print(c.class_name(), repr(c.window_text()[:250]), flush=True)
        if self.window.exists(timeout=1):
            for c in self.window.descendants()[:90]:
                print('UIA', c.element_info.control_type, c.element_info.automation_id, repr(c.window_text()[:200]), flush=True)
        self.log.seek(0)
        print(self.log.read()[-2000:].decode('utf8',errors='replace'),flush=True)

    def button(self, label):
        return self.window.child_window(control_type='Button', title_re='^'+re.escape(label))

    def click(self, label):
        control = self.button(label).wait('visible enabled', timeout=15)
        control.invoke()

    def publish(self, label, directory, target, timeout):
        # Resolve the COM pattern before timing. The wrapper's invoke() also
        # queries the accessible name and type for its action log.
        invoke = self.button(label).wait('visible enabled', timeout=15).iface_invoke.Invoke
        with publication_timer(directory, target) as elapsed:
            invoke()
            return elapsed(self.process, timeout)

    def edit(self, label):
        ident = {'Dashboard name': 'name', 'Power BI project folder': 'projectName',
                 'Cleaned file name': 'cleanName'}[label]
        control = self.window.child_window(auto_id=ident,control_type='Edit')
        if control.exists(timeout=.5):
            return control
        return self.window.child_window(title=label,control_type='Edit')

    def enter(self,label,value):
        edit = self.edit(label)
        edit.set_edit_text(value)
        observed = edit.get_value()
        assert observed == value, f'UIA edit expected {value!r}, observed {observed!r}'

    def text(self, text):
        return self.window.child_window(control_type='Text', title_re='.*'+re.escape(text)+'.*')

    def picker(self, label):
        self.click(label)
        dialog = Desktop(backend='win32').window(process=self.process.pid,class_name='#32770',title_re='Open|Select Folder|Browse For Folder')
        dialog.wait('visible',timeout=15)
        return dialog

    def pick(self, files):
        button = 'Add files' if self.button('Add files').exists(timeout=.3) else 'Choose files'
        dialog = self.picker(button)
        type_selection(dialog,files)
        dialog.wait_not('visible',timeout=20)
        self.button('Add files').wait('visible enabled',timeout=10)

    def close(self, strict=False):
        if self.process.poll() is None:
            main = Desktop(backend='win32').window(process=self.process.pid,title='DataDuck',class_name='Tauri Window')
            if main.exists(timeout=1):
                main.post_message(0x0010)   # WM_CLOSE
            try:
                self.process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                for window in Desktop(backend='win32').windows(process=self.process.pid,visible_only=True):
                    print('Window during shutdown',window.window_text(),[c.window_text() for c in window.descendants() if c.class_name()=='Static'],flush=True)
                self.process.kill()
                self.process.wait()
                if strict:
                    raise AssertionError('The launcher did not close normally')
        self.log.close()
        if strict:
            assert self.process.returncode == 0, self.process.returncode


def type_selection(dialog, files):
    edit = dialog.child_window(class_name='Edit', found_index=0)
    value = ' '.join(f'"{path}"' for path in files) if len(files)>1 else str(files[0])
    edit.set_edit_text(value)
    dialog.child_window(control_id=1).post_message(0x00F5)  # BM_CLICK


def verify_picker(app, work):
    folder = work/'picker'
    folder.mkdir()
    other = folder/'second'
    other.mkdir()
    good = folder/'giá.v2.XLSX'
    other_csv = other/'later.csv'
    good.touch()  # extension acceptance reads zero spreadsheet bytes
    other_csv.write_text('Make,Price\nA,2\n')
    dialog = app.picker('Choose files')
    for path in (folder/'typed.docx',folder/'~$locked.xlsx'):
        path.touch()
        type_selection(dialog,[path])
        alert = Desktop(backend='win32').window(process=app.process.pid,title='DataDuck',class_name='#32770')
        alert.wait('visible',timeout=10)
        alert.child_window(title='OK',class_name='Button').post_message(0x00F5)
        alert.wait_not('visible')
        dialog.wait('visible')
    type_selection(dialog,[good])
    app.button('Add files').wait('visible enabled')
    assert app.edit('Dashboard name').get_value() == 'giá.v2.html'
    app.enter('Dashboard name','custom.HTML')
    app.pick([good])
    app.pick([other_csv])
    app.text('2 files selected').wait('visible')
    assert app.edit('Dashboard name').get_value() == 'custom.HTML', app.edit('Dashboard name').get_value()
    peer = other/'second.tsv'
    peer.write_text('Make\tPrice\nB\t3\n')
    app.pick([other_csv,peer])
    app.text('3 files selected').wait('visible')
    dialog = app.picker('Add files')
    dialog.child_window(control_id=2).post_message(0x00F5)
    app.button('Add files').wait('visible enabled')
    app.text('3 files selected').wait('visible')
    (folder/'custom.HTML').touch()
    app.enter('Dashboard name','another.HTML')
    app.enter('Dashboard name','custom.HTML')
    app.text('already exists').wait('visible')
    app.click('Clear')
    app.button('Choose files').wait('visible enabled')


def verify_wide_dashboard(app, work, scratch, width, with_axis):
    source = work/'wide.csv'
    headers = ','.join(f'Field{i}' for i in range(width))
    constant_fields = ',x' * (width - 1)
    data = f'{headers}\nx{constant_fields}\n'
    if with_axis:
        data += f'y{constant_fields}\n'
    source.write_text(data)
    previous_runs = set(scratch.glob('dataduck-*'))
    app.pick([source])
    html = source.with_suffix('.html')
    elapsed = app.publish('Create dashboard', work, html, 60)
    app.button('Open dashboard').wait('visible enabled', timeout=60)
    if with_axis:
        app.click('Create Power BI project')
    app.text('16,000 columns and tables').wait('visible', timeout=60)
    assert not app.button('Create Power BI project').is_enabled()
    assert set(scratch.glob('dataduck-*')) - previous_runs
    assert f'Field{width - 1}' in html.read_text(encoding='utf-8')
    # Both early and deferred Power BI limits must still allow cleaned downloads.
    app.window.maximize()
    app.click('Clean data')
    cleaned = work/'wide-cleaned.csv'
    app.publish('Download CSV', work, cleaned, 60)
    assert cleaned.read_text(encoding='utf-8') == data
    app.click('Back to report')
    app.click('New report')
    app.button('Choose files').wait('visible enabled')
    assert set(scratch.glob('dataduck-*')) <= previous_runs
    return elapsed


def verify_clean_download(app, inputs):
    app.window.maximize()
    app.click('Clean data')
    # The heading can be exposed as either text or a heading by WebView2.
    app.window.child_window(title_re='^2 of 3 rows kept', found_index=0).wait('visible', timeout=20)
    app.button('Download CSV').wait('visible enabled')
    assert app.edit('Cleaned file name').get_value() == 'Prices-cleaned'
    existing = inputs/'Prices-cleaned.csv'
    existing.write_bytes(b'keep me')
    app.click('Download CSV')
    app.text('already exists').wait('visible')
    assert existing.read_bytes() == b'keep me'
    app.enter('Cleaned file name', 'for-scripts')
    cleaned = inputs/'for-scripts.csv'
    app.publish('Download CSV', inputs, cleaned, 20)
    with cleaned.open(encoding='utf-8', newline='') as stream:
        assert list(csv.reader(stream)) == [['Make', 'Price'], ['Alpha', '2'], ['Gamma', '']]
    app.click('Back to report')
    app.text('3 accepted rows').wait('visible')


@contextmanager
def measured_launcher(exe):
    app = Launcher(exe)
    job = None
    try:
        job = Job(app.process.pid)
        yield app, job
    except BaseException:
        app.diagnostics()
        raise
    finally:
        if job and job.handle:
            job.running.set()
            job.worker.join()
            job.kernel.CloseHandle(job.handle)
        app.close(strict=sys.exc_info()[0] is None)


def launcher_metrics(app, job):
    metrics = job.finish()
    app.log.seek(0)
    peaks = re.findall(rb'Peak session scratch: (\d+) bytes', app.log.read())
    if len(peaks) != 1:
        raise ValueError(f'Expected one dashboard scratch measurement, found {peaks!r}')
    metrics['peak_scratch_bytes'] = int(peaks[0])
    if not metrics['sampled_peak_simultaneous_private_working_set']:
        raise ValueError('Missing Windows private working-set counter')
    return metrics


def gui_run(exe, inputs, expected, case, move_input=False, desktop_fixture=None):
    with measured_launcher(exe) as (app, job):
        if move_input:
            verify_picker(app,inputs.parent)
        files = [desktop_fixture] if desktop_fixture else sorted(inputs.iterdir())
        # Explorer truncates very long *typed* paths in its filename edit.
        # These are genuine multi-selections, accumulated through Add files.
        for start_at in range(0, len(files), 3):
            app.pick(files[start_at:start_at+3])
        app.enter('Dashboard name','Prices')
        html = inputs/'Prices.html'
        timeout = 3*60*60 if case else 45
        html_time = app.publish('Create dashboard', inputs, html, timeout)
        app.button('Open dashboard').wait('visible enabled',timeout=45)
        app.text(f'{expected:,} accepted rows').wait('visible')
        assert html.is_file()
        if case:
            assert not workloads.verify_report(html,case,expected), 'HTML counts failed'
        if move_input:
            app.text('Partial report · 3 accepted rows · 1 rejected row').wait('visible')
            files[0].rename(files[0].with_suffix('.moved'))
            verify_clean_download(app, inputs)
            (inputs/'PricesBI').mkdir()
            app.click('Create Power BI project')
            app.text('already exists').wait('visible')
            assert html.is_file()
            (inputs/'PricesBI').rmdir()
        project_name = 'PriceSmoke' if desktop_fixture else 'PricesBI'
        app.enter('Power BI project folder', project_name)
        project = inputs/project_name/(project_name+'.pbip')
        project_time = app.publish('Create Power BI project', inputs, project, timeout)
        app.button('Open project').wait('visible enabled',timeout=45)
        assert project.is_file()
        if move_input:
            # The optional cleaning step must leave both original copies in the project.
            fact, = project.parent.glob('DataDuck/snapshots/*/fact-*.csv')
            with fact.open(encoding='utf-8', newline='') as stream:
                assert [row['F0001'] for row in csv.DictReader(stream)] == ['Alpha', 'Alpha', 'Gamma']
            # Reopen the same preview and save a second format after publication.
            app.click('Clean data')
            app.button('Download Excel').wait('visible enabled')
            assert app.edit('Cleaned file name').get_value() == 'for-scripts'
            app.publish('Download Excel', inputs, inputs/'for-scripts.xlsx', 20)
            app.click('Back to report')
        app.click('New report')
        app.button('Choose files').wait('visible enabled')
        return dict(startup_seconds=app.startup, html_seconds=html_time, powerbi_seconds=project_time,
                    **launcher_metrics(app, job))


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
    with tempfile.TemporaryDirectory(dir=args.work_dir) as temp:
        root = Path(temp)
        bin_dir = root/'standalone'
        bin_dir.mkdir()
        exe = bin_dir/'dataduck.exe'
        shutil.copyfile(args.exe,exe)
        print('Testing an empty-folder executable', flush=True)
        if args.desktop_fixture:
            src = args.desktop_fixture.resolve()
            results['runs'].append(gui_run(exe,src.parent,16,None,desktop_fixture=src))
        elif not args.benchmark:
            inputs = root/'inputs'
            inputs.mkdir()
            (inputs/'January.csv').write_text('Make,Price\nAlpha,2\nAlpha,2\nGamma,NULL\nBroken,"7"x\n')
            small = gui_run(exe,inputs,3,None,move_input=True)
            results['runs'].append(dict(case='three-row', **small))
            for case, width, with_axis in [('wide', 16_000, False), ('wide-one-axis', 15_967, True)]:
                folder = root/case
                folder.mkdir()
                with measured_launcher(exe) as (app, job):
                    elapsed = verify_wide_dashboard(app, folder, job.scratch, width, with_axis)
                    wide = launcher_metrics(app, job)
                    assert wide['peak_scratch_bytes'] > small['peak_scratch_bytes']
                    results['runs'].append(dict(case=case, startup_seconds=app.startup, html_seconds=elapsed, **wide))
        else:
            for case in ('csv','xlsx','many','sparse'):
                with tempfile.TemporaryDirectory(dir=root) as run:
                    inputs = Path(run)
                    rows = (workloads.generate_xlsx(inputs,case,workloads.FULL_BYTES,False,sparse_columns=8192)
                            if case in ('xlsx','sparse') else workloads.generate_csv(inputs,case,workloads.FULL_BYTES,False))
                    print(f"Generated {case} workload with {rows:,} rows", flush=True)
                    physical, expanded = workloads.input_sizes(inputs)
                    records = []
                    for repeat in range(3):
                        row = dict(case=case,repeat=repeat+1,input_bytes=physical,expanded_bytes=expanded)
                        for mode in (('gui','baseline') if repeat%2 else ('baseline','gui')):
                            if mode=='gui':
                                row.update(gui_run(exe,inputs,rows,case))
                                (inputs/'Prices.html').unlink()
                                shutil.rmtree(inputs/'PricesBI')
                            else:
                                html = root/'baseline.html'
                                command = [args.baseline.resolve(),'build',inputs,'-o',html]
                                row['baseline_html_seconds'] = baseline_html_time(command, html)
                                html.unlink()
                        results['runs'].append(row)
                        records.append(row)
                        print(json.dumps(row),flush=True)
                        args.output.write_text(json.dumps(results,indent=2))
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
