//! Hostile archives (the PHP twin's `FileBatchTest` with its `ZipCrafter`): every check that
//! guards an uploaded ZIP rejects the whole upload and leaves nothing behind.

mod common;

use common::{r, team};
use imports_for_rust_laravel::data::{RowFilter, UploadedFile};
use imports_for_rust_laravel::{ImportsError, RejectionReason, SpreadsheetFactory, imports};
use laravel::testing::prelude::*;
use miniz_oxide::deflate::compress_to_vec;

const CRC32: crc::Crc<u32> = crc::Crc::<u32>::new(&crc::CRC_32_ISO_HDLC);

/// One entry of a crafted archive; every header field is under the test's control.
#[derive(Clone)]
struct Craft {
    name: Vec<u8>,
    content: Vec<u8>,
    deflate: bool,
    flags: u16,
    unix_mode: Option<u32>,
    declared: Option<u32>,
}

fn entry(name: &str, content: &[u8]) -> Craft {
    Craft {
        name: name.as_bytes().to_vec(),
        content: content.to_vec(),
        deflate: true,
        flags: 0x0800,
        unix_mode: None,
        declared: None,
    }
}

/// A ZIP of `entries`, written by hand so a test can make it lie.
fn zip(entries: &[Craft]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for craft in entries {
        let data = if craft.deflate {
            compress_to_vec(&craft.content, 6)
        } else {
            craft.content.clone()
        };
        let crc = CRC32.checksum(&craft.content);
        let size = craft
            .declared
            .unwrap_or(u32::try_from(craft.content.len()).expect("small"));
        let compressed = u32::try_from(data.len()).expect("small");
        let method: u16 = if craft.deflate { 8 } else { 0 };
        let name_length = u16::try_from(craft.name.len()).expect("short");
        let offset = u32::try_from(out.len()).expect("small");

        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&craft.flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0, 0, 0x21, 0]);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&compressed.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_length.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&craft.name);
        out.extend_from_slice(&data);

        let made_by: u16 = if craft.unix_mode.is_some() { 0x0314 } else { 20 };
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&made_by.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&craft.flags.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&[0, 0, 0x21, 0]);
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&compressed.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_length.to_le_bytes());
        central.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        central.extend_from_slice(&(craft.unix_mode.unwrap_or(0) << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(&craft.name);
    }
    let directory_offset = u32::try_from(out.len()).expect("small");
    let count = u16::try_from(entries.len()).expect("few");
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&u32::try_from(central.len()).expect("small").to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

fn upload(bytes: &[u8]) -> UploadedFile {
    SpreadsheetFactory::file("bundle.zip", bytes).expect("a file")
}

/// Uploads `bytes` as a ZIP and returns why it was rejected; nothing may remain afterwards.
async fn rejected(bytes: &[u8]) -> laravel::Result<RejectionReason> {
    static TEAMS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let name = format!("Team{}", TEAMS.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let (team, admin) = team(&name).await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let error = owner
        .upload_files("documents", vec![upload(bytes)], None)
        .await
        .expect_err("a rejected archive");
    let ImportsError::FileRejected(rejection) = error else {
        panic!("not a rejection: {error:?}");
    };
    assert_eq!(
        laravel::db::table("import_sessions").count().await?,
        0,
        "no session survives a rejection"
    );
    assert!(stored_files().await?.is_empty(), "no file survives a rejection");
    Ok(rejection.reason)
}

async fn stored_files() -> laravel::Result<Vec<String>> {
    use futures_util::TryStreamExt;
    laravel::storage::disk("local")?.all_files("").try_collect().await
}

fn random(length: usize) -> Vec<u8> {
    // Incompressible enough: a xorshift stream.
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        })
        .collect()
}

#[laravel::test(app = common::create)]
async fn an_unsafe_entry_path_is_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    for name in [
        "../evil.txt",
        "/etc/passwd",
        "C:/Windows/evil.txt",
        "docs\\..\\..\\evil.txt",
    ] {
        let bytes = zip(&[entry("ok.txt", b"fine"), entry(name, b"x")]);
        assert_eq!(rejected(&bytes).await?, RejectionReason::ZipUnsafePath, "{name}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_symlink_entry_is_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    for name in ["link.txt", "docs/"] {
        let mut link = entry(name, b"/etc/passwd");
        link.unix_mode = Some(0o120_777);
        let bytes = zip(&[link, entry("ok.txt", b"fine")]);
        assert_eq!(rejected(&bytes).await?, RejectionReason::ZipSymlink, "{name}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_encrypted_entry_is_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut secret = entry("secret.txt", b"top secret");
    secret.flags |= 1;
    assert_eq!(rejected(&zip(&[secret])).await?, RejectionReason::ZipEncrypted);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_lying_entry_size_is_stopped_mid_stream(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // Declares 10 bytes in both headers, inflates to 3 MB of incompressible bytes (> the
    // importer's 2 MB cap): only the streaming count can tell.
    let mut big = entry("big.txt", &random(3 * 1024 * 1024));
    big.declared = Some(10);
    assert_eq!(rejected(&zip(&[big])).await?, RejectionReason::ZipEntryTooLarge);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_zip_bomb_is_stopped_by_the_ratio(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let bomb = entry("bomb.txt", &vec![0_u8; 1536 * 1024]);
    assert_eq!(rejected(&zip(&[bomb])).await?, RejectionReason::ZipRatio);
    Ok(())
}

fn create_small() -> Application {
    common::configure()
        .with_env("IMPORTS_FILES_MAX_UNCOMPRESSED", "4096")
        .create()
}

#[laravel::test(app = create_small)]
async fn the_running_total_stops_an_archive(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let bytes = zip(&[entry("a.txt", &random(3000)), entry("b.txt", &random(3000))]);
    assert_eq!(rejected(&bytes).await?, RejectionReason::ZipTooLarge);
    Ok(())
}

#[laravel::test(app = create_small)]
async fn a_lying_total_is_stopped_while_streaming(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let mut a = entry("a.txt", &random(3000));
    a.declared = Some(10);
    let mut b = entry("b.txt", &random(3000));
    b.declared = Some(10);
    assert_eq!(rejected(&zip(&[a, b])).await?, RejectionReason::ZipTooLarge);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn too_many_entries_are_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let entries: Vec<Craft> = (1..=501)
        .map(|index| entry(&format!("f{index}.txt"), index.to_string().as_bytes()))
        .collect();
    assert_eq!(rejected(&zip(&entries)).await?, RejectionReason::TooManyFiles);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_inconsistent_archive_is_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let good = zip(&[entry("a.txt", b"alpha")]);
    // The local header's name disagrees with the central directory's.
    let mut renamed = good.clone();
    renamed[30] = b'z';
    // The CRC in the local header disagrees.
    let mut crc = good.clone();
    crc[14] ^= 0xFF;
    // The central directory points outside the file.
    let mut outside = good.clone();
    let at = outside.len() - 6;
    outside[at..at + 4].copy_from_slice(&0x00FF_FFFF_u32.to_le_bytes());
    // The entry count is more than the directory can hold.
    let mut count = good.clone();
    let at = count.len() - 12;
    count[at..at + 2].copy_from_slice(&900_u16.to_le_bytes());
    for (case, bytes) in [("name", renamed), ("crc", crc), ("outside", outside), ("count", count)] {
        assert_eq!(rejected(&bytes).await?, RejectionReason::ZipInconsistent, "{case}");
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_corrupt_stream_is_rejected(app: Application) -> laravel::Result<()> {
    let _ = &app;
    // A stored entry whose bytes no longer match the CRC both headers declare.
    let mut stored = entry("a.txt", b"alpha");
    stored.deflate = false;
    let mut bytes = zip(&[stored]);
    let at = 30 + 5;
    bytes[at] = b'X';
    assert_eq!(rejected(&bytes).await?, RejectionReason::ZipInconsistent);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn metadata_and_folders_are_skipped_and_nested_zips_stay_closed(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let inner = zip(&[entry("deep.pdf", b"deep")]);
    let bytes = zip(&[
        entry("doc.pdf", b"x"),
        entry("__MACOSX/._doc.pdf", b"meta"),
        entry("folder/.DS_Store", b"meta"),
        entry("Thumbs.db", b"meta"),
        entry("folder/", b""),
        entry("inner.zip", &inner),
        entry("sub/dir/\u{17d}.pdf", b"y"),
    ]);
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner
        .upload_files("documents", vec![upload(&bytes)], None)
        .await?
        .preview(None)
        .await?;
    let rows = session.rows(Some(RowFilter::all())).await?.get().await?;
    let labels: Vec<Option<String>> = rows.into_iter().map(|row| row.label).collect();
    assert_eq!(
        labels,
        [
            Some("doc.pdf".to_owned()),
            Some("inner.zip".to_owned()),
            Some("\u{17d}.pdf".to_owned())
        ]
    );
    assert_eq!(session.counts().await?.valid, 3);
    // Entries are stored under generated names, never the archive's paths.
    let files = stored_files().await?;
    assert!(
        files
            .iter()
            .all(|file| !file.contains("sub/dir") && !file.contains(".pdf")),
        "{files:?}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_cp437_name_is_read_as_utf8(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let mut legacy = entry("x", b"%PDF-1.4 x");
    legacy.name = b"Gr\x81n.pdf".to_vec();
    legacy.flags = 0;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let session = owner
        .upload_files("documents", vec![upload(&zip(&[legacy]))], None)
        .await?;
    let rows = session.rows(Some(RowFilter::all())).await?.get().await?;
    assert_eq!(rows[0].label.as_deref(), Some("Gr\u{fc}n.pdf"));
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_non_zip_named_zip_is_a_plain_file(app: Application) -> laravel::Result<()> {
    let _ = &app;
    let (team, admin) = team("Acme").await?;
    let owner = imports().await?.for_owner(r(&team)).by(Some(r(&admin)));
    let mut session = owner
        .upload_files("documents", vec![upload(b"not a zip")], None)
        .await?
        .preview(None)
        .await?;
    assert_eq!(session.counts().await?.valid, 1);
    Ok(())
}
