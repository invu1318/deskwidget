use serde::Serialize;

pub(crate) const SIZE_UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
pub(crate) const RATE_UNITS: [&str; 5] = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];

#[derive(Serialize, Debug, PartialEq)]
pub struct Amount {
    pub value: String,
    pub unit: &'static str,
}

// 1024 단위로 줄여 네 자리 안쪽의 읽기 쉬운 값으로 만든다.
// 반올림하면 1000이 되는 값은 다음 단위로 넘겨 "1000 KB"가 나오지 않게 한다.
pub(crate) fn scale(amount: f64, units: &[&'static str; 5]) -> Amount {
    let mut value = if amount.is_finite() { amount.max(0.0) } else { 0.0 };
    let mut unit = 0;
    while value >= 999.5 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let decimals = if unit == 0 || value >= 99.95 {
        0
    } else if value >= 9.995 {
        1
    } else {
        2
    };
    Amount { value: format!("{value:.decimals$}"), unit: units[unit] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate(v: f64) -> String {
        let a = scale(v, &RATE_UNITS);
        format!("{} {}", a.value, a.unit)
    }

    #[test]
    fn scales_to_the_readable_unit() {
        assert_eq!(rate(0.0), "0 B/s");
        assert_eq!(rate(512.0), "512 B/s");
        assert_eq!(rate(1024.0), "1.00 KB/s");
        assert_eq!(rate(15.5 * 1024.0), "15.5 KB/s");
        assert_eq!(rate(250.0 * 1024.0), "250 KB/s");
        assert_eq!(rate(3.25 * 1024.0 * 1024.0), "3.25 MB/s");
        assert_eq!(rate(5.0 * 1024.0 * 1024.0 * 1024.0), "5.00 GB/s");
    }

    #[test]
    fn a_value_that_rounds_to_1000_moves_up_a_unit() {
        assert_eq!(rate(999.4), "999 B/s");
        assert_eq!(rate(1000.0), "0.98 KB/s");
        assert_eq!(rate(999.7 * 1024.0), "0.98 MB/s");
    }

    #[test]
    fn stops_at_the_largest_unit_and_survives_bad_input() {
        assert_eq!(rate(4096.0 * 1024.0 * 1024.0 * 1024.0 * 1024.0), "4096 TB/s");
        assert_eq!(rate(-5.0), "0 B/s");
        assert_eq!(rate(f64::NAN), "0 B/s");
        assert_eq!(scale(2048.0, &SIZE_UNITS), Amount { value: "2.00".into(), unit: "KB" });
    }
}
