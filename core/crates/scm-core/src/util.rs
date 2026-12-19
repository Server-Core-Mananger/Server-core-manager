//! 数值与 JSON 小工具

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn approx1(v: f64) -> serde_json::Value {
    let r = round1(v);
    if r.fract() == 0.0 {
        serde_json::json!(r as i64)
    } else {
        serde_json::json!(r)
    }
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{} …", cut)
}
