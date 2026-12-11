"""Exercise connection handoff and the installer trust boundary without changing the host."""
import base64
import hashlib
import io
import json
from pathlib import Path
from types import SimpleNamespace
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import call, patch


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packaging" / "linux"))
import public_https


class OnboardingTests(unittest.TestCase):
    def test_supported_origins_and_caddy_issuers(self):
        domain = public_https.public_origin("HTTPS://worktable.example.com:443/")
        self.assertEqual(domain, "https://worktable.example.com")
        self.assertIn("disable_http_challenge", public_https.caddyfile(domain))
        self.assertNotIn("profile shortlived", public_https.caddyfile(domain))
        for address, expected in [
            ("8.8.8.8", "https://8.8.8.8"),
            ("2001:4860:4860::8888", "https://[2001:4860:4860::8888]"),
        ]:
            origin = public_https.public_origin(address)
            config = public_https.caddyfile(origin)
            self.assertEqual(origin, expected)
            self.assertIn(f"default_sni {address}", config)
            self.assertIn("profile shortlived", config)
            self.assertIn("reverse_proxy 127.0.0.1:8765", config)

    def test_addresses_are_single_public_origins(self):
        for raw in [
            "127.0.0.1", "[::1]", "192.168.0.4", "224.0.0.251", "localhost",
            "https://internal.local", "http://worktable.example.com", "https://user@worktable.example.com",
            "https://worktable.example.com:444", "https://worktable.example.com/sub",
            "https://worktable.example.com?", "worktable.example.com\n{\n    admin 0.0.0.0\n}",
        ]:
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                public_https.public_origin(raw)

    def test_connection_code_matches_the_client_contract(self):
        endpoint = public_https.LOOPBACK
        token = "onboarding-fixture_UC-2"
        code = public_https.connection_code(endpoint, token)
        version, encoded = code.split(":", 1)
        decoded = json.loads(base64.urlsafe_b64decode(encoded + "=" * (-len(encoded) % 4)))
        self.assertEqual(version, "ct-connect-v1")
        self.assertRegex(encoded, r"^[A-Za-z0-9_-]+$")
        self.assertEqual(decoded, {"url": endpoint, "token": token})
        with self.assertRaises(RuntimeError):
            public_https.connection_code(endpoint, "invalid internal whitespace")

    def test_archive_bytes_must_match_pin_before_extraction(self):
        with tempfile.TemporaryDirectory() as tmp:
            scratch = Path(tmp)
            archive = scratch / "fixture.tar.gz"
            data = b"isolated fixture rather than an executable"
            with tarfile.open(archive, "w:gz") as package:
                item = tarfile.TarInfo("caddy")
                item.size = len(data)
                package.addfile(item, io.BytesIO(data))
            original = archive.read_bytes()
            pin = ("amd64", len(original), hashlib.sha256(original).hexdigest())
            with patch.dict(public_https.ARCHIVES, {"fixture": pin}), \
                 patch.object(public_https.platform, "machine", return_value="fixture"):
                binary = public_https.obtain_caddy(scratch, archive)
                self.assertEqual(binary.read_bytes(), data)
                binary.unlink()
                archive.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
                with self.assertRaisesRegex(RuntimeError, "SHA-256"):
                    public_https.obtain_caddy(scratch, archive)
                self.assertFalse(binary.exists())

    @unittest.skipUnless(sys.platform == "linux", "Linux installer uses systemd and flock")
    def test_install_prints_secrets_only_at_an_interactive_terminal(self):
        import install_server
        from contextlib import redirect_stdout

        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            token = "local-install-test"
            (state / "owner.key").write_text(token, encoding="utf-8")
            terminal = io.StringIO()
            with patch.object(install_server, "STATE", state), redirect_stdout(terminal):
                install_server.print_next_step(SimpleNamespace(public_address=None))
            self.assertNotIn("ct-connect-v1:", terminal.getvalue())
            self.assertNotIn(token, terminal.getvalue())
            self.assertIn("--connection-code", terminal.getvalue())

    @unittest.skipUnless(sys.platform == "linux", "Linux installer uses apt")
    def test_install_repairs_missing_pdf_components(self):
        import install_server

        with patch.object(install_server.shutil, "which", return_value=None), \
             patch.object(install_server, "command", side_effect=FileNotFoundError):
            missing = install_server.missing_runtime_packages(["center"])
            worker = install_server.missing_runtime_packages(["worker"])
        self.assertEqual(worker, ["poppler-utils", "bubblewrap"])
        self.assertEqual(missing, ["poppler-utils", "tesseract-ocr", "tesseract-ocr-eng",
                                   "tesseract-ocr-chi-sim"])

        with patch.object(install_server, "missing_runtime_packages", side_effect=[missing, []]), \
             patch.object(install_server.shutil, "which", return_value="/usr/bin/apt-get"), \
             patch.object(install_server, "command") as command:
            install_server.prepare_runtime(["center"])
        self.assertEqual(command.call_args_list, [
            call("apt-get", "update"),
            call("env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "install",
                 "-y", "--no-install-recommends", *missing),
        ])


if __name__ == "__main__":
    unittest.main(verbosity=2)
