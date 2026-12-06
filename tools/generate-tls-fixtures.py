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
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID, ObjectIdentifier


ROOT = Path(__file__).resolve().parent.parent / "crates/fp-windows/tests/fixtures/tls"


def key(name):
    scalar = int.from_bytes(hashlib.sha256(("FairPlay public test key " + name).encode()).digest(), "big") >> 1
    return ec.derive_private_key(scalar, ec.SECP256R1())


def date(year):
    return datetime(year, 1, 1, tzinfo=timezone.utc)


def certificate(name, subject_key, issuer, issuer_key, *, ca=False, start=2026, end=2028, sans=None, eku=None, extras=()):
    subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
    builder = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(issuer.subject if issuer else subject)
        .public_key(subject_key.public_key())
        .serial_number(int.from_bytes(hashlib.sha256((name + str(start) + str(end)).encode()).digest()[:19], "big"))
        .not_valid_before(date(start))
        .not_valid_after(date(end))
        .add_extension(x509.BasicConstraints(ca, None), critical=True)
        .add_extension(x509.KeyUsage(True, False, False, False, False, ca, ca, False, False), critical=True)
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(subject_key.public_key()), critical=False)
        .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(issuer_key.public_key()), critical=False)
    )
    if sans is not None:
        builder = builder.add_extension(x509.SubjectAlternativeName(sans), critical=False)
    if eku is not None:
        builder = builder.add_extension(x509.ExtendedKeyUsage(eku), critical=False)
    for extension, critical in extras:
        builder = builder.add_extension(extension, critical=critical)
    return builder.sign(issuer_key, hashes.SHA256(), ecdsa_deterministic=True)


def fixtures():
    certificates = {}
    root_key, other_key, intermediate_key, leaf_key = [key(name) for name in ["root", "other", "intermediate", "leaf"]]
    root = certificate("FairPlay Fixture Root", root_key, None, root_key, ca=True, start=2020, end=2040)
    other = certificate("FairPlay Other Fixture Root", other_key, None, other_key, ca=True, start=2020, end=2040)
    intermediate = certificate("FairPlay Fixture Issuer", intermediate_key, root, root_key, ca=True, start=2020, end=2035)
    certificates.update({"root.der": root, "other-root.der": other, "intermediate.der": intermediate})
    certificates["root-cross-signed.der"] = certificate("FairPlay Fixture Root", root_key, other, other_key, ca=True, start=2020, end=2040)
    dns = [x509.DNSName("exam.example.test"), x509.DNSName("alt.example.test")]

    def leaf(name, issuer=intermediate, issuer_key=intermediate_key, **options):
        settings = {"sans": dns, "eku": [ExtendedKeyUsageOID.SERVER_AUTH]}
        settings.update(options)
        return certificate(name, leaf_key, issuer, issuer_key, **settings)

    certificates["leaf.der"] = leaf("FairPlay Fixture Leaf")
    certificates["expired.der"] = leaf("Expired Fixture", start=2024, end=2025)
    certificates["future.der"] = leaf("Future Fixture", start=2027, end=2028)
    certificates["client-only.der"] = leaf("Client Only Fixture", eku=[ExtendedKeyUsageOID.CLIENT_AUTH])
    certificates["wildcard.der"] = leaf("Wildcard Fixture", sans=[x509.DNSName("*.example.test")])
    certificates["ip.der"] = leaf("IP Fixture", sans=[x509.IPAddress(ipaddress.ip_address("127.0.0.1"))])
    certificates["critical.der"] = leaf("Unknown Critical Fixture", extras=[(x509.UnrecognizedExtension(ObjectIdentifier("1.2.3.4.5.6.7"), b"\x05\x00"), True)])
    not_ca_key = key("not-ca")
    not_ca = certificate("Not A CA Fixture", not_ca_key, root, root_key)
    certificates["not-ca.der"] = not_ca
    certificates["not-ca-leaf.der"] = leaf("Invalid Issuer Fixture", not_ca, not_ca_key)
    constrained_key = key("constrained")
    constrained = certificate("Constrained Fixture Issuer", constrained_key, root, root_key, ca=True, extras=[(x509.NameConstraints([x509.DNSName("allowed.example.test")], None), True)])
    certificates["constrained.der"] = constrained
    certificates["excluded.der"] = leaf("Excluded Fixture", constrained, constrained_key)
    result = {name: cert.public_bytes(serialization.Encoding.DER) for name, cert in certificates.items()}
    result["bad-signature.der"] = result["leaf.der"][:-1] + bytes([result["leaf.der"][-1] ^ 1])
    manifest = {}
    for name, der in sorted(result.items()):
        digest = hashlib.sha256(der).digest()
        manifest[name] = {"sha256": digest.hex(), "pin": base64.b64encode(digest).decode(), "bytes": len(der)}
    result["manifest.json"] = (json.dumps(manifest, indent=2, sort_keys=True) + "\n").encode()
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    expected = fixtures()
    if options.check:
        for name, data in expected.items():
            if not (ROOT / name).is_file() or (ROOT / name).read_bytes() != data:
                raise SystemExit("Fixture differs: " + name)
        print(f"Verified {len(expected) - 1} deterministic DER fixtures and manifest")
    else:
        ROOT.mkdir(parents=True, exist_ok=True)
        for name, data in expected.items():
            (ROOT / name).write_bytes(data)
        print(f"Generated {len(expected) - 1} public test certificates and manifest")


if __name__ == "__main__":
    main()
