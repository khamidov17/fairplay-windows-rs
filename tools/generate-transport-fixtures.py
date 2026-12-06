import argparse
import base64
import hashlib
import ipaddress
import json
from datetime import datetime, timezone
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import pkcs12
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

ROOT = Path(__file__).resolve().parent.parent / "crates/fp-windows/tests/fixtures/transport"
PASSWORD = b"fairplay-public-test"


def key(name):
    scalar = int.from_bytes(hashlib.sha256(("FairPlay public transport test key " + name).encode()).digest(), "big") >> 1
    return ec.derive_private_key(scalar, ec.SECP256R1())


def certificate(name, private, issuer=None, issuer_key=None, ca=False, wrong=False, expired=False):
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    signer = issuer_key or private
    builder = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer.subject if issuer else subject)
        .public_key(private.public_key())
        .serial_number(int.from_bytes(hashlib.sha256(name.encode()).digest()[:19], "big"))
        .not_valid_before(datetime(2020 if not expired else 2001, 1, 1, tzinfo=timezone.utc))
        .not_valid_after(datetime(2045 if not expired else 2002, 1, 1, tzinfo=timezone.utc))
        .add_extension(x509.BasicConstraints(ca, None), critical=True)
        .add_extension(x509.KeyUsage(True, False, False, False, False, ca, ca, False, False), critical=True)
    )
    if not ca:
        names = [x509.DNSName("wrong.example.test")] if wrong else [x509.IPAddress(ipaddress.ip_address("127.0.0.1"))]
        builder = builder.add_extension(x509.SubjectAlternativeName(names), critical=False)
        builder = builder.add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.SERVER_AUTH]), critical=False)
    return builder.sign(signer, hashes.SHA256(), ecdsa_deterministic=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    root_key = key("root")
    root = certificate("FairPlay Transport Public Test Root", root_key, ca=True)
    leaf_key = key("leaf")
    roots = root.public_bytes(serialization.Encoding.DER)
    if options.check:
        assert (ROOT / "root.der").read_bytes() == roots
        manifest = json.loads((ROOT / "manifest.json").read_text())
        for name, wrong, expired in [("valid", False, False), ("wrong-host", True, False), ("expired", False, True)]:
            expected = certificate("FairPlay Transport " + name, leaf_key, root, root_key, wrong=wrong, expired=expired)
            data = (ROOT / (name + ".pfx")).read_bytes()
            private, cert, cas = pkcs12.load_key_and_certificates(data, PASSWORD)
            assert private.private_numbers() == leaf_key.private_numbers()
            assert cert.public_bytes(serialization.Encoding.DER) == expected.public_bytes(serialization.Encoding.DER)
            assert len(cas) == 1 and cas[0].public_bytes(serialization.Encoding.DER) == roots
            assert hashlib.sha256(data).hexdigest() == manifest[name + ".pfx"]
        print("Verified 3 public-test PKCS12 identities and root")
        return
    ROOT.mkdir(parents=True, exist_ok=True)
    (ROOT / "root.der").write_bytes(roots)
    manifest = {"root_pin": base64.b64encode(hashlib.sha256(roots).digest()).decode()}
    for name, wrong, expired in [("valid", False, False), ("wrong-host", True, False), ("expired", False, True)]:
        cert = certificate("FairPlay Transport " + name, leaf_key, root, root_key, wrong=wrong, expired=expired)
        encryption = (
            serialization.PrivateFormat.PKCS12.encryption_builder()
            .kdf_rounds(2048)
            .key_cert_algorithm(pkcs12.PBES.PBESv1SHA1And3KeyTripleDESCBC)
            .hmac_hash(hashes.SHA1())
            .build(PASSWORD)
        )
        data = pkcs12.serialize_key_and_certificates(name.encode(), leaf_key, cert, [root], encryption)
        (ROOT / (name + ".pfx")).write_bytes(data)
        manifest[name + ".pfx"] = hashlib.sha256(data).hexdigest()
    (ROOT / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
