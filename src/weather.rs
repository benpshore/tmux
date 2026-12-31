//! Only the two requested fields are consumed. Never forward untrusted
//! response text into tmux or keep it in the cache.
use std::{fs, path::Path, process::Command, time::Duration};

const ENDPOINT: &str = "https://wttr.in/?m&format=%25C%7C%25f";

pub fn readout(home: &Path) -> Option<String> {
    if home.join(".config/tmux-starter/no-weather").exists() {
        return None;
    }
    let dir = home.join(".cache/tmux-starter");
    let file = dir.join("weather");
    if let Ok(metadata) = fs::symlink_metadata(&file) {
        if !metadata.is_file() || metadata.len() > 128 {
            return None;
        }
        if metadata.modified().ok()?.elapsed().ok()? < Duration::from_secs(900) {
            return label(&fs::read_to_string(file).ok()?);
        }
    }
    // The status command runs asynchronously. Cache failures too, so an
    // offline client won't retry on every redraw.
    fs::create_dir_all(&dir).ok()?;
    let request = Command::new("curl")
        .args([
            "-q",
            "-fs",
            "--max-time",
            "5",
            "--max-filesize",
            "128",
            ENDPOINT,
        ])
        .output()
        .ok();
    let reading = request
        .as_ref()
        .filter(|out| out.status.success())
        .and_then(|out| std::str::from_utf8(&out.stdout).ok())
        .and_then(parse);
    let clean = reading
        .map(|(key, degrees)| format!("{key}|{degrees}"))
        .unwrap_or_default();
    let temp = dir.join(format!("weather-{}", std::process::id()));
    if fs::write(&temp, &clean).is_ok() {
        let _ = fs::rename(&temp, &file);
    }
    label(&clean)
}

fn label(input: &str) -> Option<String> {
    let (key, degrees) = parse(input)?;
    let icon = ICONS
        .iter()
        .find(|(name, _)| *name == key)
        .map_or("🌡️", |(_, icon)| *icon);
    Some(format!(" {icon} {degrees}°C"))
}

fn parse(input: &str) -> Option<(&'static str, i16)> {
    let (condition, celsius) = input.trim().split_once('|')?;
    let degrees = celsius
        .trim()
        .trim_end_matches("°C")
        .replace('−', "-")
        .parse::<i16>()
        .ok()?;
    if !(-99..=99).contains(&degrees) {
        return None;
    }
    let condition = condition.trim().to_ascii_lowercase();
    let key = ICONS
        .iter()
        .find(|(key, _)| condition.contains(key))
        .map_or("unknown", |(key, _)| *key);
    Some((key, degrees))
}

const ICONS: &[(&str, &str)] = &[
    ("thunder", "⛈️"),
    ("storm", "⛈️"),
    ("snow", "❄️"),
    ("flurr", "❄️"),
    ("ice", "🧊"),
    ("sleet", "🌨️"),
    ("rain", "🌧️"),
    ("shower", "🌧️"),
    ("drizzle", "🌧️"),
    ("fog", "🌫️"),
    ("haze", "🌫️"),
    ("wind", "💨"),
    ("partly", "⛅"),
    ("cloud", "☁️"),
    ("overcast", "☁️"),
    ("clear", "☀️"),
    ("sun", "☀️"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_icon_and_a_bounded_temperature_reach_the_status_bar() {
        assert_eq!(label("Light Snow|−11\n").unwrap(), " ❄️ -11°C");
        assert_eq!(label("Partly Cloudy|+7°C").unwrap(), " ⛅ 7°C");
        assert_eq!(label("#(command)|20").unwrap(), " 🌡️ 20°C");
        for invalid in ["0", "Sun|101", "Sunny|5#S", "Clear|18\nmore", "Rain|50°F"] {
            assert!(label(invalid).is_none());
        }
    }
}
