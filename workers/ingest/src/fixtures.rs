pub const SMALL_NZB: &str = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="track01.flac">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="100" number="1">seg-one@synthetic.invalid</segment>
<segment bytes="100" number="2">seg-two@synthetic.invalid</segment>
</segments>
</file>
</nzb>"#;

pub const SMALL_NZB_SEGMENTS: [&str; 2] =
    ["seg-one@synthetic.invalid", "seg-two@synthetic.invalid"];

pub const GAPPED_NZB: &str = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="track02 [01/02] - &quot;track02.flac&quot; yEnc (1/2)">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="100" number="1">gap-one@synthetic.invalid</segment>
<segment bytes="100" number="2">gap-missing@synthetic.invalid</segment>
</segments>
</file>
</nzb>"#;

pub const GAPPED_PAR2_SET: &str = "par2-gap-demo-01";

pub const MALFORMED_NZB: &str = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="track01.flac">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="100" number="1">seg-one@synthetic.invalid</segment>
</segments>
</nzb>"#;

pub const OVER_BYTES_NZB: &str = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="big.iso">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="42949672960" number="1">big-one@synthetic.invalid</segment>
<segment bytes="42949672960" number="2">big-two@synthetic.invalid</segment>
</segments>
</file>
</nzb>"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nzb_intake::estimate_nzb;

    #[test]
    fn fixtures_pass_the_intake_guard() {
        let small = estimate_nzb(SMALL_NZB).unwrap();
        assert_eq!(small.file_count, 1);
        assert_eq!(small.segment_count, 2);
        assert_eq!(small.declared_bytes, 200);
        let gapped = estimate_nzb(GAPPED_NZB).unwrap();
        assert_eq!(gapped.segment_count, 2);
    }
}
