#!/usr/bin/env python3
"""Renders demo/philosophy.html frame by frame in a browser and makes
docs/media/philosophy.gif from the frames with ffmpeg.

It serves the page and starts headless Chromium on it: set CHROME, or it
takes Playwright's newest cached one. With --serve it starts no browser:
open the URL it prints in any browser with WebGL and wait."""
import glob
import http.server
import os
import pathlib
import subprocess
import sys
import tempfile
import threading

ROOT = pathlib.Path(__file__).resolve().parent.parent
PAGE = ROOT / "demo" / "philosophy.html"
OUT = ROOT / "docs" / "media" / "philosophy.gif"
FPS = 15


def chrome():
    if os.environ.get("CHROME"):
        return os.environ["CHROME"]
    found = sorted(glob.glob(os.path.expanduser("~/.cache/ms-playwright/chromium-*/chrome-linux*/chrome")))
    if not found:
        sys.exit("No Chromium: set CHROME to a Chromium or Chrome binary")
    return found[-1]


def main():
    frames = pathlib.Path(tempfile.mkdtemp(prefix="aq-philosophy-"))
    done = threading.Event()

    class Handler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *a, **k):
            # The repo's root, so the page can load the fonts in site/fonts.
            super().__init__(*a, directory=str(ROOT), **k)

        def do_POST(self):  # orphan-ok: http.server calls it
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            if self.path.startswith("/frame"):
                n = int(self.path.split("n=")[1])
                (frames / f"f{n:04d}.png").write_bytes(body)
            elif self.path == "/done":
                done.set()
            self.send_response(204)
            self.end_headers()

        def log_message(self, *a):  # orphan-ok: http.server calls it
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/{PAGE.relative_to(ROOT)}?capture"
    if "--serve" in sys.argv:
        print(f"Open {url}", flush=True)
        browser = None
    else:
        browser = subprocess.Popen(
            [chrome(), "--headless=new", "--use-angle=swiftshader", "--enable-unsafe-swiftshader",
             "--window-size=960,540", "--no-first-run", "--no-default-browser-check",
             f"--user-data-dir={frames}/profile", url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        if not done.wait(300):
            sys.exit("The page did not finish rendering")
    finally:
        if browser:
            browser.kill()
        server.shutdown()
    n = len(list(frames.glob("f*.png")))
    print(f"{n} frames in {frames}")
    subprocess.run(
        ["ffmpeg", "-y", "-loglevel", "error", "-framerate", str(FPS), "-i", str(frames / "f%04d.png"),
         # 10 a second is smooth enough and keeps whole frames near 3 MB.
         "-vf", "fps=10,split[a][b];[a]palettegen=max_colors=48:stats_mode=full[p];[b][p]paletteuse=dither=none",
         # Whole frames: frames cut to the changed part, or with unchanged
         # pixels transparent, show broken in some viewers.
         "-gifflags", "-offsetting-transdiff", "-loop", "0", str(OUT)],
        check=True)
    print(f"{OUT}: {OUT.stat().st_size // 1024} KB")


if __name__ == "__main__":
    main()
