"""One interop run's files: the agent's identity and pairing keys, a test passkey, the test
agent's config, the desk's view of the agent (``public/identity.pub``, ``public/status.json``,
``pairing/pairing.key``) and a throwaway TLS certificate for the ``tailscale serve`` stand-in.

The passkey's private key goes to Chrome's virtual authenticator; its public key and id go
into the agent's file, as enrolment would put them there.
"""

from __future__ import annotations

import base64
import datetime
import hashlib
import json
import os
import secrets
import subprocess
import time
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import NameOID

HOST = "localhost"
ORIGIN = f"https://{HOST}:18481"  # the serve stand-in, as the page sees it
DESK = "127.0.0.1:18480"
PC = "100.64.0.1"  # the agent's tailnet address (in the run's own network namespace)
IPAD = "100.64.0.2"  # the browser's
AGENT_PORT = 48446


def make_run(run: Path, agent: Path) -> None:
    """Write every file a run needs into ``run``."""
    run.mkdir(parents=True, exist_ok=True)
    identity = _new_key(agent, run / "identity.key")
    _new_key(agent, run / "pairing.key")

    root = run / "root"
    (root / "public").mkdir(parents=True, exist_ok=True)
    (root / "pairing").mkdir(parents=True, exist_ok=True)
    (root / "public" / "identity.pub").write_text(identity + "\n")
    status = {"v": 1, "state": "idle", "since": int(time.time()), "fault": "", "version": "0.1.0"}
    (root / "public" / "status.json").write_text(json.dumps(status))
    # The pairing key exactly as the agent wrote it: 64 hex digits and a line end.
    desk_key = root / "pairing" / "pairing.key"
    desk_key.write_bytes((run / "pairing.key").read_bytes())
    os.chmod(desk_key, 0o600)

    passkey = ec.generate_private_key(ec.SECP256R1())
    point = passkey.public_key().public_bytes(
        serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint
    )
    pkcs8 = passkey.private_bytes(
        serialization.Encoding.DER,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    )
    cred = secrets.token_bytes(16)
    (run / "vauth.json").write_text(
        json.dumps(
            {
                "rpId": HOST,
                "credentialId": base64.b64encode(cred).decode(),
                "privateKey": base64.b64encode(pkcs8).decode(),
            }
        )
    )
    config = {
        "address": f"{PC}:{AGENT_PORT}",
        "origin": ORIGIN,
        "identity_key": "identity.key",
        "desk": {"address": DESK, "pairing_key": "pairing.key"},
        "devices": [
            {
                "label": "Chrome",
                "address": IPAD,
                "credentials": [{"id": cred.hex(), "public": point.hex()}],
            }
        ],
    }
    (run / "config.json").write_text(json.dumps(config, indent=1))
    _certificate(run)


def _new_key(agent: Path, path: Path) -> str:
    """A key file written by the agent itself; returns what it printed (the public key)."""
    path.unlink(missing_ok=True)
    done = subprocess.run(
        [str(agent), "new-key", str(path)], check=True, capture_output=True, text=True
    )
    return done.stdout.strip()


def _certificate(run: Path) -> None:
    """``tailscale serve`` is HTTPS, and the agent accepts only an ``https://`` origin. Chrome
    trusts this certificate by its key's hash (``--ignore-certificate-errors-spki-list``), so
    the page is a secure context without a certificate error and WebAuthn works."""
    key = ec.generate_private_key(ec.SECP256R1())
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, HOST)])
    now = datetime.datetime.now(datetime.UTC)
    cert = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(now - datetime.timedelta(minutes=5))
        .not_valid_after(now + datetime.timedelta(days=1))
        .add_extension(x509.SubjectAlternativeName([x509.DNSName(HOST)]), critical=False)
        .sign(key, hashes.SHA256())
    )
    (run / "tls.pem").write_bytes(cert.public_bytes(serialization.Encoding.PEM))
    (run / "tls.key").write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
    )
    spki = key.public_key().public_bytes(
        serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
    )
    (run / "tls.spki").write_text(base64.b64encode(hashlib.sha256(spki).digest()).decode())
