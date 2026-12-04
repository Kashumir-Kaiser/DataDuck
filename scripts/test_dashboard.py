"""Exercise keyboard navigation and sample search in a published offline dashboard."""
import argparse
import csv
from pathlib import Path
import shutil
import subprocess
import tempfile

from playwright.sync_api import expect, sync_playwright


def verify(exe, root):
    source = root / "orders.csv"
    html = root / "orders.html"
    with source.open("w", newline="", encoding="utf-8") as stream:
        writer = csv.writer(stream)
        writer.writerow(["Order", "Region"])
        writer.writerows((i, "South" if i % 2 else "North") for i in range(40))
    subprocess.run([exe, "build", source, "-o", html], check=True)
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=shutil.which("chromium") or shutil.which("google-chrome"))
        page = browser.new_page()
        page.context.set_offline(True)
        page.set_content(html.read_text(encoding="utf-8"))
        columns = page.locator("#columns button")
        columns.first.focus()
        page.keyboard.press("Enter")
        expect(columns.first).to_be_focused()
        page.keyboard.press("Tab")
        page.keyboard.press("Enter")
        expect(columns.nth(1)).to_be_focused()
        expect(page.locator("#detail h2")).to_have_text("Region")

        caption = page.locator("#sample-count")
        expect(caption).to_have_text("1–15 of 40 matching sample rows · 40 accepted rows")
        forward = page.get_by_role("button", name="Next Row pages")
        back = page.get_by_role("button", name="Previous Row pages")
        forward.focus()
        page.keyboard.press("Enter")
        expect(forward).to_be_focused()
        page.keyboard.press("Enter")
        expect(back).to_be_focused()
        expect(caption).to_contain_text("31–40 of 40")
        expect(page.locator("#sample tbody tr")).to_have_count(10)

        search = page.get_by_label("Search sample rows")
        search.fill("sOuTh")
        expect(search).to_be_focused()
        expect(caption).to_have_text("1–15 of 20 matching sample rows · 40 accepted rows")
        expect(page.locator("#sample tbody tr")).to_have_count(15)
        expect(page.locator("#sample tbody")).not_to_contain_text("North")
        search.fill("absent")
        expect(caption).to_contain_text("0 of 0")
        expect(page.locator("#sample")).to_have_text("No matching sample rows.")
        browser.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--exe", type=Path, required=True)
    with tempfile.TemporaryDirectory() as directory:
        verify(parser.parse_args().exe.resolve(), Path(directory))
