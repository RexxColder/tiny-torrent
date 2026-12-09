/// Human-friendly byte sizes using binary units and Spanish decimal comma.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let text = if value < 100.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    };
    format!("{} {}", text.replace('.', ","), UNITS[unit])
}

pub fn speed(bytes_per_second: u64) -> String {
    if bytes_per_second == 0 {
        "0 B/s".to_owned()
    } else {
        format!("{}/s", bytes(bytes_per_second))
    }
}

pub fn percent(fraction: f32) -> String {
    let pct = (fraction.clamp(0.0, 1.0) * 100.0) as f64;
    let text = if pct >= 99.95 {
        format!("{pct:.0}")
    } else if pct >= 10.0 {
        format!("{pct:.1}")
    } else {
        format!("{pct:.2}")
    };
    format!("{}%", text.replace('.', ","))
}

pub fn ratio(uploaded: u64, downloaded: u64) -> String {
    if downloaded == 0 {
        "—".to_owned()
    } else {
        format!("{:.2}", uploaded as f64 / downloaded as f64).replace('.', ",")
    }
}

pub fn uptime(seconds: u64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min")
    } else {
        format!("{seconds} s")
    }
}

pub fn short_hash(hash: &str) -> String {
    if hash.len() > 12 {
        format!("{}…{}", &hash[..6], &hash[hash.len() - 4..])
    } else {
        hash.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_use_spanish_decimal_comma() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1,5 KiB");
        assert_eq!(bytes(10 * 1024 * 1024), "10,0 MiB");
        assert_eq!(speed(0), "0 B/s");
        assert_eq!(speed(1536), "1,5 KiB/s");
        assert_eq!(percent(1.0), "100%");
        assert_eq!(percent(0.5), "50,0%");
        assert_eq!(percent(0.0), "0,00%");
        assert_eq!(ratio(0, 0), "—");
        assert_eq!(ratio(2048, 1024), "2,00");
        assert_eq!(short_hash("0123456789abcdef"), "012345…cdef");
        assert_eq!(short_hash("corto"), "corto");
    }

    #[test]
    fn uptime_is_human_readable() {
        assert_eq!(uptime(5), "5 s");
        assert_eq!(uptime(90), "1 min");
        assert_eq!(uptime(3600 + 120), "1 h 2 min");
    }
}
