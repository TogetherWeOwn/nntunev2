//! Seals one generated FLAC file the way ingest does. The keys and identities are made up.

use std::{env, error::Error, fs, path::Path};

use nntune_core::{
    digest_enrollment::DigestEnrollment,
    digest_page::page_hash,
    media_envelope::{wrap_scheme2, EnvelopeContext},
    playback_custody::CustodySnapshot,
};

const CHUNK: usize = 65_536;
const ROOT: [u8; 32] = [7; 32];

fn id(n: u8) -> [u8; 16] {
    [0, 0, 0, 0, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, n]
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [flac, out, object] = args.as_slice() else {
        return Err("usage: media <flac> <out-dir> <object-number>".into());
    };
    let (plain, out) = (fs::read(flac)?, Path::new(out));
    let object = id(object.parse()?);
    let (map, root_version, generation) = (id(6), id(7), id(4));
    let owned = [id(1), id(2), object, generation, id(5)];
    let mut seal = DigestEnrollment::new(plain.len() as u64, owned, map)?;
    let context = EnvelopeContext {
        identities: [root_version, id(1), id(2), object, generation, id(5)],
        plaintext_len: plain.len() as u64,
        header: seal.header().to_bytes(),
    };
    let envelope = wrap_scheme2(&ROOT, &context, seal.key().expose_secret())
        .map_err(|error| format!("{error:?}"))?;
    let mut sealed = context.header.to_vec();
    let mut pages = Vec::new();
    for chunk in plain.chunks(CHUNK) {
        let part = seal.seal_chunk(chunk)?;
        sealed.extend_from_slice(&part.bytes);
        pages.extend(part.page);
    }
    let manifest = seal.finish()?;
    let snapshot = CustodySnapshot {
        bearer_sha256: [0; 32],
        catalogue_reference: object,
        reference_id: object,
        identities: context.identities,
        map_id: map,
        plaintext_len: context.plaintext_len,
        plaintext_sha256: *manifest.plaintext_sha256(),
        bucket: "fixture-media".into(),
        key: format!("media/{}/{}", hex(&object), hex(&generation)),
        media_version: "media-v1".into(),
        page_versions: (0..pages.len()).map(|n| format!("page-{n}")).collect(),
        usable_until_unix: 0,
        header: context.header.to_vec(),
        envelope_record: envelope.to_vec(),
        page_hashes: pages
            .iter()
            .map(|page| page_hash(page).ok_or("bad page"))
            .collect::<Result<_, _>>()?,
    };
    fs::create_dir_all(out)?;
    fs::write(out.join("sealed.bin"), sealed)?;
    for (n, page) in pages.iter().enumerate() {
        fs::write(out.join(format!("page-{n:08x}.bin")), page)?;
    }
    fs::write(out.join("custody.json"), serde_json::to_vec(&snapshot)?)?;
    Ok(())
}
