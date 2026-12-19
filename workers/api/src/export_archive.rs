use crate::preference_rows::{AccountExportData, EXPORT_MAX_ROWS};
use serde_json::{json, Value};

const MAX_ARCHIVE_BYTES: usize = 16 * 1024 * 1024;

const NOT_COLLECTED: [&str; 16] = [
    "sessions",
    "app_keys",
    "libraries",
    "legacy_library",
    "playlists",
    "genres",
    "usage_totals",
    "billing_accounts",
    "subscriptions",
    "invoices",
    "billing_operations",
    "deletion_state",
    "security_activity",
    "legacy_provider_vault",
    "listenbrainz_links",
    "follows",
];

#[derive(Debug, PartialEq, Eq)]
pub struct TooLarge;

fn civil(epoch_secs: i64) -> (i64, i64, i64) {
    let z = epoch_secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub fn utc_date(epoch_secs: u64) -> String {
    let (year, month, day) = civil(i64::try_from(epoch_secs).unwrap_or(0));
    format!("{year:04}-{month:02}-{day:02}")
}

fn iso(epoch_secs: i64) -> String {
    let (year, month, day) = civil(epoch_secs);
    let of_day = epoch_secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.000000Z",
        of_day / 3_600,
        of_day % 3_600 / 60,
        of_day % 60
    )
}

fn collected(rows: Vec<Value>) -> Value {
    json!({"status": "collected", "rows": rows})
}

fn cell(value: &str) -> String {
    let mut text: String = value
        .chars()
        .flat_map(|c| match c {
            '\r' | '\n' => vec![c],
            c if c.is_control() => format!("\\u{:04x}", u32::from(c)).chars().collect(),
            c => vec![c],
        })
        .collect();
    if text.trim_start().starts_with(['=', '+', '-', '@']) {
        text.insert(0, '\'');
    }
    if text.contains([',', '"', '\r', '\n']) {
        text = format!("\"{}\"", text.replace('"', "\"\""));
    }
    text
}

fn csv<const N: usize>(header: [&str; N], rows: impl Iterator<Item = [String; N]>) -> Vec<u8> {
    let mut out = String::new();
    let mut line = |cells: &mut dyn Iterator<Item = String>| {
        out.push_str(&cells.collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    };
    line(&mut header.iter().map(|h| (*h).to_owned()));
    for row in rows {
        line(&mut row.iter().map(|c| cell(c)));
    }
    out.into_bytes()
}

const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0, |crc, byte| {
        CRC_TABLE[usize::from((crc as u8) ^ byte)] ^ (crc >> 8)
    })
}

fn zip(mut files: Vec<(&str, Vec<u8>)>) -> Result<Vec<u8>, TooLarge> {
    const DOS_DATE_1980: u16 = 0x0021;
    files.sort_by_key(|(name, _)| *name);
    let word = |n: usize| u32::try_from(n).map_err(|_| TooLarge);
    let half = |n: usize| u16::try_from(n).map_err(|_| TooLarge);
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, content) in &files {
        let (offset, size, crc, name_len) = (
            word(out.len())?,
            word(content.len())?,
            crc32(content),
            half(name.len())?,
        );
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&DOS_DATE_1980.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(content);

        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&((3_u16 << 8) | 20).to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&[0; 4]);
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&DOS_DATE_1980.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&[0; 8]);
        central.extend_from_slice(&(0o100_600_u32 << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let (entries, central_offset) = (half(files.len())?, word(out.len())?);
    let central_size = word(central.len())?;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&entries.to_le_bytes());
    out.extend_from_slice(&entries.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&[0; 2]);
    Ok(out)
}

pub fn build(data: &AccountExportData, now: u64) -> Result<Vec<u8>, TooLarge> {
    let rows = data.sign_in_methods.len()
        + data.likes.len()
        + data.listens.len()
        + data.exclusions.len()
        + data
            .saved
            .iter()
            .map(|item| 1 + item.track_ids.len())
            .sum::<usize>()
        + data.hidden.len()
        + data.signals.len();
    if rows > usize::try_from(EXPORT_MAX_ROWS).map_err(|_| TooLarge)? {
        return Err(TooLarge);
    }
    let generated_at = iso(i64::try_from(now).map_err(|_| TooLarge)?);
    let sign_in_methods = data.sign_in_methods.iter().map(|m| {
        json!({"cred_id": m.cred_id, "registered_at": iso(m.registered_at), "sign_count": m.sign_count})
    });
    let likes = data.likes.iter().map(|l| {
        let mut like =
            json!({"kind": l.kind, "target_id": l.target_id, "added_at": iso(l.created_at)});
        if let Some(release) = &l.release_mbid {
            like["release_mbid"] = json!(release);
        }
        if let Some(place) = &l.place {
            like["place"] = json!(place);
        }
        like
    });
    let listens = data.listens.iter().map(|l| {
        json!({"track_id": l.track_id, "event": l.event, "recorded_at": iso(l.recorded_at), "playback_id": l.playback_id})
    });
    let exclusions = data.exclusions.iter().map(
        |e| json!({"kind": e.kind, "target_id": e.target_id, "created_at": iso(e.created_at)}),
    );
    let saved = data.saved.iter().map(|s| {
        json!({
            "kind": s.kind, "item_id": s.item_id, "title": s.title, "subtitle": s.subtitle,
            "art_path": s.art_path, "track_ids": s.track_ids,
            "saved_at": iso(s.saved_at.div_euclid(1000)),
            "pinned_at": s.pinned_at.map(|at| iso(at.div_euclid(1000))),
        })
    });
    let hidden = data.hidden.iter().map(|h| {
        json!({"kind": h.kind, "mbid": h.mbid, "title": h.title, "artist": h.artist, "created_at": iso(h.created_at)})
    });
    let signals = data.signals.iter().map(|t| {
        json!({
            "kind": t.kind, "target_id": t.target_id, "signal": t.signal,
            "snooze_until": t.snooze_until.map(iso),
            "created_at": iso(t.created_at), "updated_at": iso(t.updated_at),
        })
    });
    let settings = serde_json::to_value(&data.settings).map_err(|_| TooLarge)?;
    let mut document = json!({
        "schema_version": 1,
        "generated_at": generated_at,
        "account": {
            "id": data.account.id,
            "email": data.account.email,
            "created_at": iso(data.account.created_at),
            "deleting_at": data.account.deleting_at.map(iso),
        },
        "sign_in_methods": collected(sign_in_methods.collect()),
        "likes": collected(likes.collect()),
        "listening_history": collected(listens.collect()),
        "settings": collected(vec![settings]),
        "taste_exclusions": collected(exclusions.collect()),
        "saved_library": collected(saved.collect()),
        "hidden": collected(hidden.collect()),
        "taste_signals": collected(signals.collect()),
    });
    for key in NOT_COLLECTED {
        document[key] = json!({"status": "not_collected", "rows": []});
    }
    let mut account_json = serde_json::to_string_pretty(&document).map_err(|_| TooLarge)?;
    account_json.push('\n');

    let library = csv(
        ["kind", "target_id", "added_at"],
        data.likes
            .iter()
            .map(|l| [l.kind.clone(), l.target_id.clone(), iso(l.created_at)]),
    );
    let history = csv(
        ["recorded_at", "event", "track_id", "playback_id"],
        data.listens.iter().map(|l| {
            [
                iso(l.recorded_at),
                l.event.clone(),
                l.track_id.clone(),
                l.playback_id.clone(),
            ]
        }),
    );
    let mut coverage = vec![
        format!(
            "sign_in_methods: collected ({} rows)",
            data.sign_in_methods.len()
        ),
        format!("likes: collected ({} rows)", data.likes.len()),
        format!("listening_history: collected ({} rows)", data.listens.len()),
        "settings: collected (1 row)".to_owned(),
        format!(
            "taste_exclusions: collected ({} rows)",
            data.exclusions.len()
        ),
        format!("saved_library: collected ({} rows)", data.saved.len()),
        format!("hidden: collected ({} rows)", data.hidden.len()),
        format!("taste_signals: collected ({} rows)", data.signals.len()),
    ];
    coverage.extend(
        NOT_COLLECTED
            .iter()
            .map(|k| format!("{k}: not_collected (0 rows)")),
    );
    let readme = [
        "NNTune account export, schema_version 1".to_owned(),
        format!("Generated at {generated_at}"),
        "account.json: every collected source with its coverage status.".to_owned(),
        "library.csv: songs and releases you liked (identity and time only).".to_owned(),
        "listening_history.csv: listening events, newest first.".to_owned(),
        "CSV is UTF-8; cells that start with = + - or @ have an apostrophe prefix.".to_owned(),
        "not_collected means this server holds no data for that source. Saved albums, followed artists, saved playlists and your own playlists are in saved_library.".to_owned(),
        "Never included: passkey keys, session tokens, other members' data, audio or cover art."
            .to_owned(),
        "Coverage:".to_owned(),
    ]
    .into_iter()
    .chain(coverage)
    .map(|line| line + "\n")
    .collect::<String>();

    let files = vec![
        ("account.json", account_json.into_bytes()),
        ("library.csv", library),
        ("listening_history.csv", history),
        ("README.txt", readme.into_bytes()),
    ];
    if files.iter().map(|(_, bytes)| bytes.len()).sum::<usize>() > MAX_ARCHIVE_BYTES {
        return Err(TooLarge);
    }
    zip(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preference_rows::{
        ExclusionRow, ExportAccount, ExportHidden, ExportListen, ExportSaved, ExportSignInMethod,
        LikeRow, MemberSettings, TasteDbRow,
    };

    fn data() -> AccountExportData {
        AccountExportData {
            account: ExportAccount {
                id: "user-1".into(),
                email: "member@example.test".into(),
                created_at: 1_700_000_000,
                deleting_at: None,
            },
            sign_in_methods: vec![ExportSignInMethod {
                cred_id: "cred-a".into(),
                registered_at: 1_700_000_100,
                sign_count: 4,
            }],
            likes: vec![LikeRow {
                created_at: 1_700_000_200,
                kind: "track".into(),
                target_id: "=HYPERLINK(\"x\")".into(),
                release_mbid: Some("33333333-3333-4333-8333-333333333333".into()),
                place: Some(crate::member_playlists::Place {
                    medium_no: 1,
                    track_no: 3,
                }),
            }],
            listens: vec![ExportListen {
                playback_id: "00000000-0000-4000-8000-000000000001".into(),
                track_id: "track,1".into(),
                event: "complete".into(),
                recorded_at: 1_700_000_300,
            }],
            settings: MemberSettings::default(),
            exclusions: vec![ExclusionRow {
                kind: "playlist".into(),
                target_id: "pl-1".into(),
                created_at: 1_700_000_400,
            }],
            saved: vec![ExportSaved {
                kind: "playlist".into(),
                item_id: "11111111-1111-4111-8111-111111111111".into(),
                title: "Road trip".into(),
                subtitle: String::new(),
                art_path: None,
                track_ids: vec!["a".into(), "b".into()],
                saved_at: 1_700_000_500_000,
                pinned_at: None,
            }],
            hidden: vec![ExportHidden {
                kind: "artist".into(),
                mbid: "22222222-2222-4222-8222-222222222222".into(),
                title: "Name".into(),
                artist: String::new(),
                created_at: 1_700_000_600,
            }],
            signals: vec![TasteDbRow {
                kind: "track".into(),
                target_id: "t-1".into(),
                signal: "snooze".into(),
                snooze_until: Some(1_700_000_700),
                created_at: 1_700_000_650,
                updated_at: 1_700_000_660,
            }],
        }
    }

    fn members(zip: &[u8]) -> Vec<(String, u16, u32, u32, Vec<u8>)> {
        let u16_at = |at: usize| usize::from(u16::from_le_bytes([zip[at], zip[at + 1]]));
        let u32_at =
            |at: usize| u32::from_le_bytes([zip[at], zip[at + 1], zip[at + 2], zip[at + 3]]);
        let end = zip.len() - 22;
        assert_eq!(u32_at(end), 0x0605_4b50);
        let (count, mut at) = (u16_at(end + 10), u32_at(end + 16) as usize);
        let mut found = Vec::new();
        for _ in 0..count {
            assert_eq!(u32_at(at), 0x0201_4b50);
            let (method, crc, size) = (
                u16_at(at + 10) as u16,
                u32_at(at + 16),
                u32_at(at + 20) as usize,
            );
            let (name_len, mode) = (u16_at(at + 28), u32_at(at + 38) >> 16);
            let local = u32_at(at + 42) as usize;
            let name = String::from_utf8(zip[at + 46..at + 46 + name_len].to_vec()).unwrap();
            let body = local + 30 + u16_at(local + 26);
            assert_eq!(u32_at(at + 12) >> 16, 0x0021, "fixed 1980 date");
            found.push((name, method, crc, mode, zip[body..body + size].to_vec()));
            at += 46 + name_len;
        }
        found
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn archive_is_a_stored_deterministic_zip_with_the_named_members() {
        let zip = build(&data(), 1_700_001_000).unwrap();
        assert_eq!(zip, build(&data(), 1_700_001_000).unwrap());
        let files = members(&zip);
        let names: Vec<_> = files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "README.txt",
                "account.json",
                "library.csv",
                "listening_history.csv"
            ]
        );
        for (name, method, crc, mode, content) in &files {
            assert_eq!((*method, *mode), (0, 0o100_600), "{name}");
            assert_eq!(*crc, crc32(content), "{name}");
        }
        let json: Value = serde_json::from_slice(&files[1].4).unwrap();
        assert_eq!(json["schema_version"], 1);
        assert_eq!(json["generated_at"], "2023-11-14T22:30:00.000000Z");
        assert_eq!(json["account"]["email"], "member@example.test");
        assert_eq!(json["sign_in_methods"]["rows"][0]["cred_id"], "cred-a");
        assert_eq!(
            json["likes"]["rows"][0],
            json!({"kind": "track", "target_id": "=HYPERLINK(\"x\")", "added_at": "2023-11-14T22:16:40.000000Z",
                "release_mbid": "33333333-3333-4333-8333-333333333333", "place": {"medium_no": 1, "track_no": 3}})
        );
        assert_eq!(json["settings"]["rows"][0]["streaming_quality"], "auto");
        assert_eq!(json["taste_exclusions"]["rows"][0]["target_id"], "pl-1");
        assert_eq!(
            json["saved_library"]["rows"][0]["track_ids"],
            json!(["a", "b"])
        );
        assert_eq!(
            json["saved_library"]["rows"][0]["saved_at"],
            "2023-11-14T22:21:40.000000Z"
        );
        assert_eq!(
            json["hidden"]["rows"][0]["mbid"],
            "22222222-2222-4222-8222-222222222222"
        );
        assert_eq!(json["taste_signals"]["rows"][0]["signal"], "snooze");
        assert_eq!(
            json["playlists"],
            json!({"status": "not_collected", "rows": []})
        );
    }

    #[test]
    fn csv_escapes_formulas_and_commas_and_the_archive_holds_no_secrets() {
        let zip = build(&data(), 1_700_001_000).unwrap();
        let files = members(&zip);
        let library = String::from_utf8(files[2].4.clone()).unwrap();
        assert_eq!(
            library,
            "kind,target_id,added_at\r\ntrack,\"'=HYPERLINK(\"\"x\"\")\",2023-11-14T22:16:40.000000Z\r\n"
        );
        let history = String::from_utf8(files[3].4.clone()).unwrap();
        assert!(history.contains("\"track,1\""));
        let everything = String::from_utf8_lossy(&zip).to_string();
        for secret in ["public_key", "key_hmac"] {
            assert!(!everything.contains(secret), "{secret}");
        }
    }

    #[test]
    fn an_account_over_the_row_limit_fails_whole() {
        let mut big = data();
        let listen = |i: usize| ExportListen {
            playback_id: String::new(),
            track_id: i.to_string(),
            event: "start".into(),
            recorded_at: 0,
        };
        big.listens = (0..=EXPORT_MAX_ROWS as usize).map(listen).collect();
        assert_eq!(build(&big, 1), Err(TooLarge));
        big.listens.truncate(10);
        assert!(build(&big, 1).is_ok());
        big.saved = (0..13)
            .map(|i| ExportSaved {
                kind: "playlist".into(),
                item_id: i.to_string(),
                title: "t".into(),
                subtitle: String::new(),
                art_path: None,
                track_ids: vec!["id".into(); 2000],
                saved_at: 0,
                pinned_at: None,
            })
            .collect();
        assert_eq!(build(&big, 1), Err(TooLarge));
    }

    #[test]
    fn an_archive_over_the_size_cap_fails_whole() {
        let mut big = data();
        big.saved = vec![ExportSaved {
            kind: "playlist".into(),
            item_id: "1".into(),
            title: "t".repeat(MAX_ARCHIVE_BYTES),
            subtitle: String::new(),
            art_path: None,
            track_ids: Vec::new(),
            saved_at: 0,
            pinned_at: None,
        }];
        assert_eq!(build(&big, 1), Err(TooLarge));
    }

    #[test]
    fn dates_are_utc_civil_dates() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(951_782_400), "2000-02-29");
        assert_eq!(iso(-1), "1969-12-31T23:59:59.000000Z");
    }
}
