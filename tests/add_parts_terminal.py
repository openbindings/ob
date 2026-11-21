"""POSIX terminal checks. Run after cargo build, or set OB_BIN to a release build."""
import errno
import json
import os
from pathlib import Path
import pty
import select
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
OB = Path(os.environ.get("OB_BIN", ROOT / "target/debug/ob")).resolve()
DOC = '{"openbindings":"0.2.0","operations":{"createTask":{"aliases":["create"]}}}'


class AddTerminalTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(dir=ROOT / "target")
        self.addCleanup(scratch.cleanup)
        self.directory = scratch.name
        self.doc = Path(self.directory, "doc")
        self.doc.write_text(DOC)

    def launch(self, *args, stderr_to_terminal=True):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        try:
            child = subprocess.Popen(
                [OB, *args], cwd=self.directory, stdin=slave,
                stderr=slave if stderr_to_terminal else subprocess.PIPE, stdout=subprocess.PIPE,
            )
        finally:
            os.close(slave)
        self.addCleanup(self.reap, child)
        return child, master

    @staticmethod
    def reap(child):
        if child.poll() is None:
            child.kill()
        child.communicate()

    def read_until(self, master, marker):
        stream = b""
        while marker not in stream:
            self.assertTrue(select.select([master], [], [], 5)[0], f"missing {marker!r}: {stream!r}")
            try:
                part = os.read(master, 65536)
            except OSError as exc:
                if exc.errno != errno.EIO:
                    raise
                part = b""
            self.assertTrue(part, f"terminal closed before {marker!r}: {stream!r}")
            stream += part
        return stream

    def test_schema_prompt(self):
        child, master = self.launch("schema", "add", "doc", "Task")
        self.read_until(master, b"Schema (JSON, @FILE, or #/schemas/name): ")
        os.write(master, b'{"type":"integer"}\n')
        self.read_until(master, b"added schema Task (reference: #/schemas/Task)")
        self.assertEqual(child.communicate(timeout=5)[0], b"")
        self.assertEqual(child.returncode, 0)
        self.assertEqual(json.loads(self.doc.read_text())["schemas"]["Task"], {"type": "integer"})

    def test_dependency_prompt_resolves_the_entered_alias(self):
        child, master = self.launch("dependency", "add", "doc", "queue", "--kind", "opaque")
        self.read_until(master, b"Operation (key or alias): ")
        os.write(master, b"create\n")
        self.read_until(master, b"added dependency queue")
        self.assertEqual(child.communicate(timeout=5)[0], b"")
        self.assertEqual(child.returncode, 0)
        self.assertEqual(json.loads(self.doc.read_text())["dependencies"]["queue"],
                         {"operation": "createTask", "kinds": ["opaque"]})

    def test_all_values_or_yes_complete_with_no_answer(self):
        for group, values in [("schema", ["false"]), ("dependency", ["--operation", "createTask"])]:
            with self.subTest(group=group):
                child, _ = self.launch(group, "add", "doc", "Part", "--yes")
                self.assertEqual(child.wait(timeout=5), 2)
                child, _ = self.launch(group, "add", "doc", "Part", *values)
                self.assertEqual(child.wait(timeout=5), 0)

    def test_redirected_stderr_disables_questions(self):
        for group in ["schema", "dependency"]:
            child, _ = self.launch(group, "add", "doc", "Part", stderr_to_terminal=False)
            stdout, stderr = child.communicate(timeout=5)
            self.assertEqual((child.returncode, stdout), (2, b""))
            self.assertIn(
                b" is required without a terminal\nhint: ob " + group.encode() + b" add --help shows the syntax",
                stderr,
            )

    def test_stdin_document_with_missing_value_fails_before_reading(self):
        for group in ["schema", "dependency"]:
            child, _ = self.launch(group, "add", "-", "Part")
            self.assertEqual(child.wait(timeout=5), 2)

    def test_an_editor_save_during_the_prompt_is_preserved(self):
        child, master = self.launch("schema", "add", "doc", "Task")
        self.read_until(master, b"Schema (JSON, @FILE, or #/schemas/name): ")
        newer = DOC.replace("createTask", "updateTask")
        self.doc.write_text(newer)
        os.write(master, b"true\n")
        self.read_until(master, b"the document changed since it was read; retry the edit")
        self.assertEqual(child.wait(timeout=5), 3)
        self.assertEqual(self.doc.read_text(), newer)


if __name__ == "__main__":
    unittest.main(verbosity=2)
