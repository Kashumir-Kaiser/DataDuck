"""Exercise the clock used by the CLI benchmark with real short-lived processes."""
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from benchmark import measured_run


def main():
    samples = []
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        for delay in (0.0064, 0.0266) * 4:
            command = [sys.executable, "-S", "-c", f"import time; time.sleep({delay}); raise SystemExit(7)"]
            start = time.perf_counter()
            result = measured_run(command, root / "log", root)
            elapsed = result["elapsed_seconds"]
            assert delay <= elapsed <= time.perf_counter() - start + 0.000001, result
            assert result["exit_code"] == 7 and result["peak_working_set_bytes"] > 0, result
            samples.append(round(elapsed * 1_000_000))
    print(f"Short process durations (microseconds): {samples}")
    # Python 3.12's Windows monotonic clock gives only whole milliseconds.
    assert any(us % 1000 for us in samples), samples


if __name__ == "__main__":
    main()
