//! `GET` and `PUT /v1/me/settings`: the member's saved choices. Cookie session
//! only. A member who never saved anything reads every default. `PUT` is a
//! partial update; unknown keys, an empty object and `null` on a column that
//! cannot clear are all refused.

use super::*;
use crate::preference_rows::{Gender, MemberSettings, SettingsPatch, StreamingQuality};

pub(super) const PATH: &str = crate::native_rest::MEMBER_SETTINGS_PATH;

const EARLIEST_BIRTHDAY: &str = "1900-01-01";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    #[serde(default, deserialize_with = "present")]
    show_unavailable: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    tailored_recommendations: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    streaming_quality: Option<StreamingQuality>,
    #[serde(default, deserialize_with = "present")]
    mono_audio: Option<bool>,
    #[serde(default, deserialize_with = "nullable")]
    country: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    birthday: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    gender: Option<Option<Gender>>,
    #[serde(default, deserialize_with = "present")]
    email_news: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    email_new_music: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    autoplay: Option<bool>,
}

// A key that is present must carry a value; an explicit null is not "unset".
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

fn nullable<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

fn valid_country(value: &str) -> bool {
    value.len() == 2 && value.bytes().all(|b| b.is_ascii_uppercase())
}

/// `YYYY-MM-DD`, a real calendar day between 1900-01-01 and `today`. The
/// fixed-width form makes the string comparison a date comparison.
fn valid_birthday(value: &str, today: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
    {
        return false;
    }
    let number = |range: std::ops::Range<usize>| value[range].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(0..4), number(5..7), number(8..10));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day) && (EARLIEST_BIRTHDAY..=today).contains(&value)
}

/// Parse and validate a `PUT` body; `None` is a 422.
fn parse_patch(raw: &[u8], now: u64) -> Option<SettingsPatch> {
    // Serde structs also accept positional arrays without this object check.
    if raw.iter().copied().find(|b| !b.is_ascii_whitespace()) != Some(b'{') {
        return None;
    }
    let body: Body = serde_json::from_slice(raw).ok()?;
    let patch = SettingsPatch {
        show_unavailable: body.show_unavailable,
        tailored_recommendations: body.tailored_recommendations,
        streaming_quality: body.streaming_quality,
        mono_audio: body.mono_audio,
        country: body.country,
        birthday: body.birthday,
        gender: body.gender,
        email_news: body.email_news,
        email_new_music: body.email_new_music,
        autoplay: body.autoplay,
    };
    if patch == SettingsPatch::default() {
        return None;
    }
    if let Some(Some(country)) = &patch.country {
        valid_country(country).then_some(())?;
    }
    if let Some(Some(birthday)) = &patch.birthday {
        valid_birthday(birthday, &crate::export_archive::utc_date(now)).then_some(())?;
    }
    Some(patch)
}

fn answer(settings: &MemberSettings) -> Response {
    match serde_json::to_string(settings) {
        Ok(body) => serialized_json_response(200, body),
        Err(_) => internal(),
    }
}

pub(super) async fn get<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = match preference_authenticate(ctx, req, false).await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    match ctx.store.member_settings(&claims.user_id).await {
        Ok(settings) => answer(&settings),
        Err(_) => unavailable(),
    }
}

pub(super) async fn put<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, req: &Request) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let (claims, _) = match preference_authenticate(ctx, req, true).await {
        Ok(pair) => pair,
        Err(resp) => return resp,
    };
    let Some(patch) = parse_patch(&req.body, ctx.now) else {
        return validation_failed("invalid settings");
    };
    match ctx
        .store
        .put_member_settings(&claims.user_id, &patch, ctx.now)
        .await
    {
        Ok(settings) => answer(&settings),
        Err(_) => unavailable(),
    }
}
