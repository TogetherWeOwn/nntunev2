pub const GATE_FAILURE_THRESHOLD: f64 = 1.0 / GATE_FAILURE_DENOMINATOR as f64;
const GATE_FAILURE_DENOMINATOR: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateVerdict {
    pub failures: u64,
    pub total: u64,
    pub failure_rate: f64,
    pub go: bool,
}

pub fn evaluate_gate(failures: u64, total: u64) -> GateVerdict {
    if total == 0 || failures > total {
        return GateVerdict {
            failures,
            total,
            failure_rate: 1.0,
            go: false,
        };
    }
    let failure_rate = failures as f64 / total as f64;
    GateVerdict {
        failures,
        total,
        failure_rate,
        go: failures <= total / GATE_FAILURE_DENOMINATOR,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCategory {
    LabelMusic,
    AudioTrack,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProbeRecord {
    pub kind: String,
    pub status: u16,
    pub bytes: u64,
    pub ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VideoMeasurement {
    pub video_id: String,
    pub category: VideoCategory,
    pub player_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    #[serde(default)]
    pub probes: Vec<ProbeRecord>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_five_percent_is_no_go() {
        let verdict = evaluate_gate(6, 100);
        assert!(!verdict.go);
    }
}
