"""Exercise the clock used by the CLI benchmark with real short-lived processes."""
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from benchmark import measured_run


def verify_linux_memory(root):
    executable = Path(__file__).resolve().parents[1] / "target/release/dataduck"
    source = root / "one.csv"
    source.write_text("Price\n1\n")
    command = [executable, "build", source, "-o", root / "out.html", "--overwrite"]
    def peak():
        result = measured_run(command, root / "build.log", root)
        assert result["exit_code"] == 0, result
        assert result["peak_working_set_source"] == "DataDuck /proc/self/status VmHWM", result
        return result["peak_working_set_bytes"]
    before = peak()
    allocation = bytearray(64 * 1024 * 1024)
    allocation[::4096] = b"x" * (len(allocation) // 4096)
    after = peak()
    print(f"DataDuck peak RSS with and without 64 MiB in the driver: {after}, {before}")
    assert abs(after - before) < 8 * 1024 * 1024, (before, after)


def main():
    samples = []
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        if sys.platform.startswith("linux"):
            verify_linux_memory(root)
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
