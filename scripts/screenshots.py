"""Playwright viewport & layout verification script (writes screenshots/ and exits non-zero on overflow/console errors)."""

import os
import sys
from pathlib import Path
from playwright.sync_api import sync_playwright

BASE_URL = os.getenv("MANGADL_URL", "http://127.0.0.1:8000")
OUT_DIR = Path(__file__).resolve().parent.parent / "screenshots"

VIEWPORTS = [
    (360, 740),
    (390, 844),
    (768, 1024),
    (1440, 900),
]
VIEWS = ["add", "queue", "library", "history", "settings"]
THEMES = ["dark", "light"]


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    failures = []

    with sync_playwright() as p:
        browser = p.chromium.launch()
        try:
            for width, height in VIEWPORTS:
                for theme in THEMES:
                    context = browser.new_context(viewport={"width": width, "height": height})
                    page = context.new_page()
                    console_errors = []
                    page.on("console", lambda msg: console_errors.append(msg.text) if msg.type == "error" else None)
                    page.on("pageerror", lambda err: console_errors.append(str(err)))

                    page.add_init_script(f"localStorage.setItem('mangadl_theme', '{theme}');")
                    page.goto(f"{BASE_URL}/#add", wait_until="domcontentloaded")
                    page.wait_for_timeout(600)

                    for view in VIEWS:
                        page.evaluate(f"window.location.hash = '#{view}';")
                        page.wait_for_timeout(1000)

                        metrics = page.evaluate("""() => {
                            const cw = document.documentElement.clientWidth;
                            const sw = document.documentElement.scrollWidth;
                            const main = document.querySelector('.main-content');
                            const overflowing = [];
                            if (main) {
                                for (const el of main.querySelectorAll('*')) {
                                    const rect = el.getBoundingClientRect();
                                    if (rect.width > 0 && rect.height > 0 && rect.right > cw + 1) {
                                        overflowing.push({
                                            tag: el.tagName.toLowerCase(),
                                            cls: el.className,
                                            right: Math.round(rect.right),
                                            cw,
                                        });
                                        if (overflowing.length >= 5) break;
                                    }
                                }
                            }
                            return { cw, sw, overflow: sw - cw, overflowing };
                        }""")

                        shot_name = f"{width}x{height}-{view}-{theme}.png"
                        page.screenshot(path=str(OUT_DIR / shot_name), full_page=False)

                        status = "OK"
                        if metrics["overflow"] > 0 or metrics["overflowing"]:
                            status = "OVERFLOW"
                            failures.append(
                                f"{shot_name}: overflow={metrics['overflow']}px, els={metrics['overflowing']}"
                            )
                        print(f"[{status}] {shot_name} | scrollWidth={metrics['sw']} clientWidth={metrics['cw']}")

                    if console_errors:
                        failures.append(f"console errors ({width}x{height} {theme}): {console_errors}")
                    context.close()
        finally:
            browser.close()

    if failures:
        print("\nFAILURES DETECTED:")
        for f in failures:
            print(" -", f)
        return 1

    print("\nAll 40 viewport x view x theme checks passed with 0 horizontal overflow and 0 console errors!")
    return 0


if __name__ == "__main__":
    sys.exit(main())
