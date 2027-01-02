//! `flac_import <file> [chunk bytes] [stored output]` prints import evidence as JSON.
//! An output path requests a second pass that writes the stored FLAC.
//! The `fingerprint` feature adds the fingerprint version and hex bytes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::Instant;

use nntune_core::flac_import::{FileDigest, FlacImport, FlacImporter, ImportError};
use serde_json::{json, Value};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest(digest: &FileDigest) -> Value {
    json!({ "sha256": hex(&digest.sha256), "bytes": digest.bytes })
}

fn import(file: &mut File, chunk: usize) -> std::io::Result<Result<FlacImport, ImportError>> {
    let mut importer = FlacImporter::new();
    let mut buf = vec![0; chunk];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(importer.finish());
        }
        if let Err(error) = importer.push(&buf[..n]) {
            return Ok(Err(error));
        }
    }
}

fn store(
    file: &mut File,
    imported: &FlacImport,
    out: &str,
    chunk: usize,
) -> Result<FileDigest, Box<dyn std::error::Error>> {
    let plan = &imported.storage;
    let mut stored = File::create(out)?;
    stored.write_all(plan.preamble())?;
    let mut digest = plan.stored_digest();
    file.seek(SeekFrom::Start(plan.source_audio().start))?;
    let mut buf = vec![0; chunk];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.push(&buf[..n]).map_err(|e| format!("{e:?}"))?;
        stored.write_all(&buf[..n])?;
    }
    Ok(digest.finish().map_err(|e| format!("{e:?}"))?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: flac_import <file> [chunk bytes] [stored output]")?;
    let chunk = args
        .next()
        .map(|n| n.parse())
        .transpose()?
        .unwrap_or(64 << 10);
    let out = args.next();
    let mut file = File::open(&path)?;
    let mut stdout = std::io::stdout().lock();
    let started = Instant::now();
    let imported = match import(&mut file, chunk)? {
        Ok(imported) => imported,
        Err(error) => {
            writeln!(
                stdout,
                "{}",
                json!({ "file": path, "error": format!("{error:?}") })
            )?;
            return Ok(());
        }
    };
    let import_seconds = started.elapsed().as_secs_f64();
    let stored = out
        .map(|out| store(&mut file, &imported, &out, chunk))
        .transpose()?;
    let source = &imported.source;
    let audio = &imported.audio;
    writeln!(
        stdout,
        "{}",
        json!({
            "file": path,
            "received": digest(&imported.received),
            "exact_key": audio.key(),
            "audio": {
                "sample_rate": audio.sample_rate(),
                "bits_per_sample": audio.bits_per_sample(),
                "channels": audio.channels(),
                "channel_mask": audio.channel_mask(),
                "samples": audio.samples(),
                "decoded_sha256": hex(&audio.decoded_sha256()),
            },
            "source": {
                "blocks": source.blocks.iter().map(|b| json!({
                    "kind": b.kind, "offset": b.offset, "len": b.len,
                    "sha256": hex(&b.sha256), "kept": b.payload.is_some(),
                })).collect::<Vec<_>>(),
                "vendor": source.vendor,
                "fields": source.fields.iter().map(|f| json!([f.block, f.name, f.value])).collect::<Vec<_>>(),
                "pictures": source.pictures.iter().map(|p| json!({
                    "block": p.block, "type": p.picture_type, "mime": p.mime,
                    "description": p.description, "size": [p.width, p.height],
                    "sha256": hex(&p.sha256), "bytes": p.data.len(),
                })).collect::<Vec<_>>(),
            },
            "storage": {
                "preamble_bytes": imported.storage.preamble().len(),
                "source_audio": [imported.storage.source_audio().start, imported.storage.source_audio().end],
                "stored_bytes": imported.storage.stored_bytes(),
                "duration_ms": imported.storage.seek().duration_ms(),
                "stored": stored.as_ref().map(digest),
            },
            "fingerprint": fingerprint(&imported),
            "import_seconds": import_seconds,
        })
    )?;
    Ok(())
}

#[cfg(feature = "fingerprint")]
fn fingerprint(imported: &FlacImport) -> Value {
    match &imported.fingerprint {
        Ok(f) => json!({ "version": f.version(), "bytes": hex(f.bytes()) }),
        Err(why) => json!({ "error": format!("{why:?}") }),
    }
}

#[cfg(not(feature = "fingerprint"))]
fn fingerprint(_: &FlacImport) -> Value {
    Value::Null
}
