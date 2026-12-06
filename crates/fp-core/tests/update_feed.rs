use fp_core::update::UpdateAnswer;
use fp_core::update_feed::{MAX_FEED_BYTES, MAX_PACKAGE_BYTES, select_full_release};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};

fn archive(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in entries {
        zip.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
fn package() -> Vec<u8> {
    archive(&[
        (
            "FairPlay.Exam.nuspec",
            "<?xml version=\"1.0\"?><package xmlns=\"http://schemas.microsoft.com/packaging/2010/07/nuspec.xsd\"><metadata><id>FairPlay.Exam</id><version>0.9.1</version><description>FairPlay</description></metadata></package>",
        ),
        ("lib/net45/FairPlay.Shell.exe", "test fixture only"),
    ])
}
fn asset(bytes: &[u8]) -> Value {
    json!({"PackageId":"FairPlay.Exam", "Version":"0.9.1", "Type":"Full", "FileName":"FairPlay.Exam-0.9.1-full.nupkg", "SHA1":"unused", "SHA256":hex::encode(Sha256::digest(bytes)), "Size":bytes.len(), "NotesMarkdown":"notes", "NotesHTML":"<p>notes</p>"})
}
fn release(asset: Value) -> Option<fp_core::update_feed::FullRelease> {
    select_full_release(
        &serde_json::to_vec(&json!({"Assets":[asset]})).unwrap(),
        "FairPlay.Exam",
        "0.9.0",
        None,
    )
    .ok()
    .flatten()
}
#[test]
fn actual_velopack_fields_and_deflated_nuspec_verify() {
    let bytes = package();
    let release = release(asset(&bytes)).unwrap();
    assert_eq!(release.package_id(), "FairPlay.Exam");
    assert_eq!(release.version(), "0.9.1");
    assert_eq!(release.filename(), "FairPlay.Exam-0.9.1-full.nupkg");
    assert_eq!(release.size(), bytes.len() as u64);
    release.verify(&mut Cursor::new(bytes)).unwrap();
}
#[test]
fn rejects_bad_names_versions_hashes_sizes_and_foreign_identity() {
    for (field, value) in [
        ("FileName", json!("../FairPlay.Exam-0.9.1-full.nupkg")),
        ("FileName", json!("FairPlay.Exam-0.9.1-full.nupkg:ads")),
        ("Version", json!("v0.9.1")),
        ("Version", json!("0.9.1/evil")),
        ("SHA256", json!("a".repeat(63))),
        ("SHA256", json!("g".repeat(64))),
        ("Size", json!(0)),
        ("Size", json!(MAX_PACKAGE_BYTES + 1)),
        ("PackageId", json!("Other.App")),
    ] {
        let mut entry = asset(&package());
        entry[field] = value;
        assert!(release(entry).is_none(), "{field}");
    }
    assert!(
        select_full_release(
            &vec![b' '; MAX_FEED_BYTES + 1],
            "FairPlay.Exam",
            "0.9.0",
            None
        )
        .is_err()
    );
}
#[test]
fn selects_newest_full_and_never_downgrades_or_selects_delta() {
    let bytes = package();
    let mut old = asset(&bytes);
    old["Version"] = json!("0.9.0");
    old["FileName"] = json!("FairPlay.Exam-0.9.0-full.nupkg");
    let mut delta = asset(&bytes);
    delta["Type"] = json!("Delta");
    delta["Version"] = json!("99.0.0");
    let feed = serde_json::to_vec(&json!({"Assets":[old, delta, asset(&bytes)]})).unwrap();
    assert_eq!(
        select_full_release(&feed, "FairPlay.Exam", "0.9.0", None)
            .unwrap()
            .unwrap()
            .version(),
        "0.9.1"
    );
    assert!(
        select_full_release(&feed, "FairPlay.Exam", "0.9.1", None)
            .unwrap()
            .is_none()
    );
    let duplicate = serde_json::to_vec(&json!({"Assets":[asset(&bytes),asset(&bytes)]})).unwrap();
    assert!(select_full_release(&duplicate, "FairPlay.Exam", "0.9.0", None).is_err());
}
#[test]
fn server_hash_must_match_and_can_supply_missing_sha256() {
    let bytes = package();
    let mut entry = asset(&bytes);
    let answer = UpdateAnswer::parse(&json!({"latest_version":"0.9.1", "package_sha256":{"FairPlay.Exam-0.9.1-full.nupkg":hex::encode(Sha256::digest(&bytes))}}), &url::Url::parse("https://exam.test/").unwrap()).unwrap();
    entry["SHA256"] = Value::Null;
    let feed = serde_json::to_vec(&json!({"Assets":[entry.clone()]})).unwrap();
    assert!(
        select_full_release(&feed, "FairPlay.Exam", "0.9.0", Some(&answer))
            .unwrap()
            .is_some()
    );
    assert!(select_full_release(&feed, "FairPlay.Exam", "0.9.0", None).is_err());
    entry["SHA256"] = json!("f".repeat(64));
    assert!(
        select_full_release(
            &serde_json::to_vec(&json!({"Assets":[entry]})).unwrap(),
            "FairPlay.Exam",
            "0.9.0",
            Some(&answer)
        )
        .is_err()
    );
}
#[test]
fn package_size_hash_truncation_and_append_are_bound_to_release() {
    let bytes = package();
    let release = release(asset(&bytes)).unwrap();
    let mut corrupt = bytes.clone();
    corrupt[20] ^= 1;
    assert!(release.verify(&mut Cursor::new(corrupt)).is_err());
    assert!(
        release
            .verify(&mut Cursor::new(&bytes[..bytes.len() - 1]))
            .is_err()
    );
    let mut longer = bytes;
    longer.push(0);
    assert!(release.verify(&mut Cursor::new(longer)).is_err());
}
#[test]
fn refuses_manifest_identity_dtd_entities_duplicate_values_and_nesting() {
    for metadata in [
        "<id>Other</id><version>0.9.1</version>",
        "<id>FairPlay.Exam</id><version>0.9.2</version>",
        "<id>FairPlay.Exam</id><id>FairPlay.Exam</id><version>0.9.1</version>",
        "<id>FairPlay.Exam</id><id/><version>0.9.1</version>",
        "<id>FairPlay.Exam<x/></id><version>0.9.1</version>",
        "<id xmlns=\"evil\">FairPlay.Exam</id><version>0.9.1</version>",
        "<id>FairPlay.Exam&x;</id><version>0.9.1</version>",
        "<extra><id>FairPlay.Exam</id></extra><version>0.9.1</version>",
    ] {
        let bytes = archive(&[(
            "FairPlay.Exam.nuspec",
            &format!("<package><metadata>{metadata}</metadata></package>"),
        )]);
        assert!(
            release(asset(&bytes))
                .unwrap()
                .verify(&mut Cursor::new(bytes))
                .is_err()
        );
    }
    let bytes = archive(&[(
        "FairPlay.Exam.nuspec",
        "<!DOCTYPE package [<!ENTITY x 'FairPlay.Exam'>]><package><metadata><id>&x;</id><version>0.9.1</version></metadata></package>",
    )]);
    assert!(
        release(asset(&bytes))
            .unwrap()
            .verify(&mut Cursor::new(bytes))
            .is_err()
    );
}
#[test]
fn refuses_zip_paths_duplicate_manifests_and_expansion_limits() {
    let manifest =
        "<package><metadata><id>FairPlay.Exam</id><version>0.9.1</version></metadata></package>";
    for name in [
        "../evil",
        "C:/evil",
        "lib\\evil",
        "/evil",
        "lib/evil.",
        "lib//evil",
        "lib/CON.txt",
        "lib/lpt1",
        "lib/NUL",
        "lib/evil?.txt",
    ] {
        let bytes = archive(&[("FairPlay.Exam.nuspec", manifest), (name, "payload")]);
        assert!(
            release(asset(&bytes))
                .unwrap()
                .verify(&mut Cursor::new(bytes))
                .is_err(),
            "{name}"
        );
    }
    for entries in [
        vec![
            ("FairPlay.Exam.nuspec", manifest),
            ("Other.nuspec", manifest),
        ],
        vec![("nested/FairPlay.Exam.nuspec", manifest)],
        vec![
            ("FairPlay.Exam.nuspec", manifest),
            ("LIB/one", "x"),
            ("lib/one", "y"),
        ],
    ] {
        let bytes = archive(&entries);
        assert!(
            release(asset(&bytes))
                .unwrap()
                .verify(&mut Cursor::new(bytes))
                .is_err()
        );
    }
    let large = " ".repeat(65_537);
    let bytes = archive(&[("FairPlay.Exam.nuspec", &large)]);
    assert!(
        release(asset(&bytes))
            .unwrap()
            .verify(&mut Cursor::new(bytes))
            .is_err()
    );
}

#[test]
fn refuses_file_directory_aliases_before_manifest_decompression() {
    let manifest =
        "<package><metadata><id>FairPlay.Exam</id><version>0.9.1</version></metadata></package>";
    for entries in [
        vec![("FairPlay.Exam.nuspec", manifest), ("a", "x"), ("a/", "y")],
        vec![("FairPlay.Exam.nuspec", manifest), ("a", "x"), ("a/b", "y")],
        vec![("FairPlay.Exam.nuspec", manifest), ("a/b", "x"), ("a", "y")],
    ] {
        let bytes = archive(&entries);
        assert!(
            release(asset(&bytes))
                .unwrap()
                .verify(&mut Cursor::new(bytes))
                .is_err()
        );
    }
}

#[test]
fn refuses_encrypted_and_overexpanded_archive_metadata() {
    let bytes = package();
    let mut encrypted = bytes.clone();
    for index in 0..encrypted.len() - 10 {
        let offset = match &encrypted[index..index + 4] {
            b"PK\x03\x04" => 6,
            b"PK\x01\x02" => 8,
            _ => continue,
        };
        encrypted[index + offset] |= 1;
    }
    assert!(
        release(asset(&encrypted))
            .unwrap()
            .verify(&mut Cursor::new(encrypted))
            .is_err()
    );
    let mut oversized = bytes;
    let central = oversized
        .windows(4)
        .position(|w| w == b"PK\x01\x02")
        .unwrap();
    oversized[central + 24..central + 28]
        .copy_from_slice(&(2u32 * 1024 * 1024 * 1024 + 1).to_le_bytes());
    assert!(
        release(asset(&oversized))
            .unwrap()
            .verify(&mut Cursor::new(oversized))
            .is_err()
    );
}

#[test]
fn exact_duplicate_zip_names_cannot_hide_in_library_index() {
    let manifest =
        "<package><metadata><id>FairPlay.Exam</id><version>0.9.1</version></metadata></package>";
    let mut bytes = archive(&[
        ("FairPlay.Exam.nuspec", manifest),
        ("lib/a.txt", "a"),
        ("lib/b.txt", "b"),
    ]);
    for index in 0..bytes.len() - 9 {
        if &bytes[index..index + 9] == b"lib/b.txt" {
            bytes[index + 4] = b'a';
        }
    }
    assert!(
        release(asset(&bytes))
            .unwrap()
            .verify(&mut Cursor::new(bytes))
            .is_err()
    );
}
