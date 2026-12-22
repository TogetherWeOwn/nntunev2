pub const HEAD_BYTES: u64 = 256 * 1024;

pub fn head_range() -> String {
    format!("bytes=0-{}", HEAD_BYTES - 1)
}

pub fn mid_range_from_head(status: u16, range: &str, bytes: u64) -> Option<String> {
    if status != 206 || bytes != HEAD_BYTES {
        return None;
    }
    let (unit, range) = range.split_once(' ')?;
    let (span, total) = range.split_once('/')?;
    if !unit.eq_ignore_ascii_case("bytes")
        || span != format!("0-{}", HEAD_BYTES - 1)
        || !total.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    mid_range(total.parse().ok()?)
}

fn mid_range(total_bytes: u64) -> Option<String> {
    if total_bytes <= HEAD_BYTES {
        return None;
    }
    let start = total_bytes / 2 - HEAD_BYTES / 2;
    if start == 0 {
        return None;
    }
    Some(format!("bytes={}-{}", start, start + HEAD_BYTES - 1))
}
