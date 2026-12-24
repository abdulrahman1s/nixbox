import base64
import hashlib
import tempfile
import threading
import time
import unittest
from compression import zstd
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest import mock

from app_updates import download, nixcache
from app_updates.download import Control, DownloadError, Fetcher, Stopped, fetch_to_store
from app_updates.sources import Download

DATA = bytes(range(256)) * 4096  # 1 MiB


def sri(data):
    return "sha256-" + base64.b64encode(hashlib.sha256(data).digest()).decode()


class Server(ThreadingHTTPServer):
    """Serves DATA badly: `plan` holds what each request does in turn."""

    def __init__(self, plan=(), ranges=True, data=DATA):
        super().__init__(("127.0.0.1", 0), Handler)
        self.plan, self.ranges, self.data, self.seen = list(plan), ranges, data, []
        threading.Thread(target=self.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server_port}/file.bin"


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        server, wanted = self.server, self.headers.get("Range")
        server.seen.append(wanted)
        step = server.plan.pop(0) if server.plan else "all"
        if isinstance(step, tuple):  # ("status", code)
            self.send_response(step[1])
            self.end_headers()
            return
        start = int(wanted[6:-1]) if wanted and server.ranges else 0
        body = server.data[start:]
        self.send_response(206 if start else 200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        # An int step: send that many bytes, then hang up.
        try:
            self.wfile.write(body if step == "all" else body[:step])
        except ConnectionError:
            pass


class DownloadCase(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.target = self.folder / "file.bin"
        self.states = []

    def serve(self, *args, **kwargs):
        server = Server(*args, **kwargs)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return server

    def fetcher(self, control=None):
        return Fetcher(control or Control(), lambda *details: self.states.append(details), wait_unit=0.001)


class FetcherTest(DownloadCase):
    def test_dropped_connections_continue_where_they_stopped(self):
        server = self.serve([300_000, 200_000, ("status", 503), "all"])
        self.fetcher().fetch(server.url, self.target, len(DATA))
        self.assertEqual(self.target.read_bytes(), DATA)
        self.assertEqual(server.seen, [None, "bytes=300000-", "bytes=500000-", "bytes=500000-"])
        self.assertIn("reconnecting", [state[0] for state in self.states])

    def test_continues_after_a_restart(self):
        self.target.write_bytes(DATA[:700_000])
        server = self.serve()
        self.fetcher().fetch(server.url, self.target, len(DATA))
        self.assertEqual((self.target.read_bytes(), server.seen), (DATA, ["bytes=700000-"]))

    def test_server_without_ranges_starts_over(self):
        self.target.write_bytes(b"x" * 1000)
        server = self.serve(ranges=False)
        self.fetcher().fetch(server.url, self.target, len(DATA))
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_unknown_size(self):
        server = self.serve([300_000, "all"])
        self.fetcher().fetch(server.url, self.target)
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_missing_file_fails_at_once(self):
        server = self.serve([("status", 404)])
        with self.assertRaisesRegex(DownloadError, "404"):
            self.fetcher().fetch(server.url, self.target, len(DATA))
        self.assertEqual(len(server.seen), 1)

    def test_gives_up_but_keeps_the_part(self):
        server = self.serve([300_000] + [("status", 503)] * 50)
        with self.assertRaisesRegex(DownloadError, "kept"):
            self.fetcher().fetch(server.url, self.target, len(DATA))
        self.assertEqual(self.target.stat().st_size, 300_000)

    def test_pause_then_resume(self):
        control, server = Control(limit=2_000_000), self.serve()
        worker = threading.Thread(target=self.fetcher(control).fetch, args=(server.url, self.target, len(DATA)))
        worker.start()
        time.sleep(0.15)
        control.pause()
        time.sleep(0.2)
        held = self.target.stat().st_size
        time.sleep(0.2)
        self.assertEqual(self.target.stat().st_size, held)
        self.assertTrue(0 < held < len(DATA))
        self.assertEqual(self.states[-1][0], "paused")
        control.limit = 0
        control.resume()
        worker.join(10)
        self.assertEqual(self.target.read_bytes(), DATA)

    def test_cancel_while_paused_keeps_the_part(self):
        control, server = Control(), self.serve()
        self.target.write_bytes(DATA[:5000])
        control.pause()
        threading.Timer(0.05, control.stop).start()
        with self.assertRaises(Stopped):
            self.fetcher(control).fetch(server.url, self.target, len(DATA))
        self.assertEqual(self.target.stat().st_size, 5000)

    def test_side_by_side_downloads_share_the_limit(self):
        control, server = Control(limit=2_000_000), self.serve()
        start, targets = time.monotonic(), [self.target.with_name(name) for name in ("one", "two")]
        threads = [threading.Thread(target=self.fetcher(control.child()).fetch, args=(server.url, target, len(DATA))) for target in targets]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(20)
        self.assertGreater(time.monotonic() - start, 2 * len(DATA) / 2_000_000 * 0.8)
        self.assertEqual([target.read_bytes() for target in targets], [DATA, DATA])

    def test_speed_limit(self):
        server = self.serve()
        start = time.monotonic()
        self.fetcher(Control(limit=1_000_000)).fetch(server.url, self.target, len(DATA))
        self.assertGreater(time.monotonic() - start, 0.85)
        self.assertLess(time.monotonic() - start, 3)


class MirrorTest(DownloadCase):
    """Files of a binary cache."""

    def archive(self, name, content, packed=None, needs=(), listed=None):
        """`listed` is the checksum of the packed file as the cache names it."""
        packed = zstd.compress(content) if packed is None else packed
        self.contents[f"/nar/{name}"] = packed
        info = "\n".join([f"URL: nar/{name}", "Compression: zstd", f"NarHash: sha256:{hashlib.sha256(content).hexdigest()}",
                          f"NarSize: {len(content)}", f"References: {' '.join(needs)}"])
        return nixcache.Archive(f"/nix/store/{name[0] * 32}-{name}", info,
                                Download(f"{self.address}/nar/{name}", listed or sri(packed), len(packed)), {})

    def setUp(self):
        self.contents = contents = {}

        class Files(BaseHTTPRequestHandler):
            def do_GET(self):
                data = contents.get(self.path)
                self.send_response(200 if data is not None else 404)
                self.send_header("Content-Length", str(len(data or b"")))
                self.end_headers()
                self.wfile.write(data or b"")

            def log_message(self, *_):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Files)
        self.address = f"http://127.0.0.1:{server.server_port}"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.mirror = nixcache.Mirror(folder.name)

    def fetch(self, *archives):
        bad = self.mirror.fetch(archives, Control(), lambda *_: None)
        return [archive.path[44:] for archive in bad]

    def test_outdated_checksum_of_the_packed_file(self):
        """What counts is the content, as for Nix."""
        self.assertEqual(self.fetch(self.archive("a", b"content" * 999, listed=sri(b"packed differently"))), [])

    def test_a_bad_file_does_not_stop_the_others(self):
        good, gone = self.archive("a", b"fine"), self.archive("d", b"gone")
        del self.contents["/nar/d"]
        wrong = self.archive("b", b"content", packed=zstd.compress(b"other!!"), listed=sri(b"x"))
        broken = self.archive("c", b"content", packed=b"no archive", listed=sri(b"x"))
        self.assertEqual(self.fetch(wrong, good, broken, gone), ["b", "c", "d"])
        self.assertTrue(self.mirror.file(good).exists())
        self.assertFalse(self.mirror.file(wrong).exists())

    def test_many_bad_files_end_it(self):
        archives = [self.archive(f"a{number}", b"x") for number in range(nixcache.MAX_BAD + 5)]
        self.contents.clear()
        with self.assertRaises(DownloadError):
            self.fetch(*archives)

    def test_wrong_size_in_the_list(self):
        archive = self.archive("a", b"content" * 99)
        for size in (3, 10**6):
            archive.download = Download(archive.download.url, archive.download.hash, size)
            self.assertEqual(self.fetch(archive), [])

    def test_what_needs_a_bad_file_comes_later(self):
        a, b, c, d = (self.archive(name, b"", needs=[f"{need * 32}-{need}" for need in needs])
                      for name, needs in (("a", "a"), ("b", "a"), ("c", "b"), ("d", "")))
        self.assertEqual(nixcache.after([a, b, c, d], [a]), [b, c])
        self.assertEqual(nixcache.after([a, b, c, d], []), [])


class StoreTest(DownloadCase):
    def run_store(self, server, held=None):
        item = Download(server.url, sri(DATA), len(DATA))
        if held is not None:
            part = download.partial_path(self.folder, "app", item)
            part.parent.mkdir(parents=True)
            part.write_bytes(held)
        added = []
        with (mock.patch.object(download, "store_path", return_value=self.folder / "missing"),
              mock.patch.object(download, "add_to_store", side_effect=lambda file, _: added.append(file.read_bytes()))):
            fetch_to_store(item, "app", self.folder, Control(), lambda *_: None)
        return added

    def test_damaged_part_is_downloaded_again(self):
        self.assertEqual(self.run_store(self.serve(), held=b"x" * 1000), [DATA])

    def test_wrong_file_never_reaches_the_store(self):
        with self.assertRaisesRegex(DownloadError, "checksum"):
            self.run_store(self.serve(data=b"y" * len(DATA)))

    def test_replaced_release_is_cleaned_up(self):
        old = self.folder / "app" / "oldrelease"
        old.mkdir(parents=True)
        (old / "file.bin").write_bytes(b"old")
        self.run_store(self.serve())
        self.assertEqual(list((self.folder / "app").iterdir()), [])
