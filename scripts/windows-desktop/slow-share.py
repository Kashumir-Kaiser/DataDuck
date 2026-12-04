"""Drive a real validation against an unresponsive SMB target on an isolated switch."""
from pathlib import Path
import os
import sys
import tempfile
import time

import psutil
from launcher import Launcher, type_selection


def pending_lookup():
    return any(conn.status == psutil.CONN_SYN_SENT and conn.raddr and
               conn.raddr.ip == '198.18.72.2' and conn.raddr.port == 445
               for conn in psutil.net_connections(kind='tcp'))


def main():
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        src = root / 'sales.csv'
        src.write_text('Make,Price\nA,1\n')
        output = root / 'destination'
        output.mkdir()
        app = Launcher(Path(sys.argv[1]).resolve())
        try:
            app.pick([src])
            dialog = app.picker('Change folder')
            type_selection(dialog, [output])
            dialog.wait_not('visible', timeout=20)
            app.button('Create dashboard').wait('visible enabled', timeout=15)
            output.rename(root / 'original')
            os.symlink(r'\\198.18.72.2\SlowDataDuck', output, target_is_directory=True)
            app.enter('Dashboard name', 'time-pending-UNC-validation')
            end = time.monotonic() + 10
            while not pending_lookup():
                if time.monotonic() > end:
                    app.diagnostics()
                    raise AssertionError('Expected a pending SMB TCP connection on the private switch')
                time.sleep(0.05)
            started = time.monotonic()
            app.click('Clear')
            app.button('Choose files').wait('visible enabled', timeout=4)
            elapsed = time.monotonic() - started
            assert pending_lookup(), 'The SMB request must still be pending after the UI responds'
            assert app.button('Create dashboard').is_enabled() is False
            print('Cleared the launcher selection in %.3f seconds with a pending SMB request.' % elapsed)
        finally:
            # Restore the ordinary directory even when the UI assertion fails.
            if output.is_symlink():
                output.unlink()
            app.close(strict=sys.exc_info()[0] is None)


if __name__ == '__main__':
    main()
