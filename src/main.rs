use chrono::{DateTime, Local, Timelike};
use fontdue::{Font, FontSettings};
use image::{imageops::FilterType, Rgb, RgbImage};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const W: u32 = 758;
const H: u32 = 1024;
const DW: u32 = 600;
const DH: u32 = 800;
const MAP: (i32, i32, i32, i32) = (33, 115, 567, 473);
const CENTER: (f64, f64) = (53.0793, 8.8017); // public Bremen demo center
const TILE: u32 = 256;
const MERCATOR_LIMIT: f64 = 85.05112878;
const INK: Rgb<u8> = Rgb([25, 27, 28]);
const PAPER: Rgb<u8> = Rgb([245, 245, 245]);

#[derive(Debug, Deserialize)]
struct Config {
    version: u8,
    name: String,
    latitude: f64,
    longitude: f64,
    #[serde(default = "default_query_radius")]
    query_radius_km: u32,
    #[serde(default)]
    query_radius_nm: Option<u32>,
    #[serde(default)]
    api_key: String,
    #[serde(default = "default_refresh_seconds")]
    refresh_seconds: u64,
    #[serde(default = "default_pause_start")]
    pause_start: String,
    #[serde(default = "default_pause_end")]
    pause_end: String,
    #[serde(skip)]
    cooldown_path: PathBuf,
}

fn default_refresh_seconds() -> u64 {
    180
}

fn minimum_refresh_seconds(api_key: &str) -> u64 {
    if api_key.trim().is_empty() {
        180
    } else {
        120
    }
}

fn validate_refresh_seconds(api_key: &str, seconds: u64) -> Result<(), String> {
    let minimum = minimum_refresh_seconds(api_key);
    if seconds < minimum {
        return Err(format!(
            "refresh_seconds must be at least {minimum}{}",
            if api_key.trim().is_empty() {
                " without an API key"
            } else {
                ""
            }
        ));
    }
    Ok(())
}
fn default_pause_start() -> String {
    "23:00".into()
}
fn default_pause_end() -> String {
    "07:00".into()
}
fn parse_clock(s: &str) -> Option<u32> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn paused_at(minute: u32, start: u32, end: u32) -> bool {
    if start == end {
        false
    } else if start < end {
        minute >= start && minute < end
    } else {
        minute >= start || minute < end
    }
}

fn default_query_radius() -> u32 {
    15
}

fn query_radius_nautical_miles(km: u32) -> u32 {
    (km as f64 / 1.852).ceil() as u32
}

impl Config {
    fn load(path: &str) -> Result<Self, String> {
        let contents = fs::read_to_string(path).map_err(|e| {
            format!("cannot read {path}: {e}; copy config.example.json to config.local.json")
        })?;
        let mut config: Self =
            serde_json::from_str(&contents).map_err(|e| format!("invalid {path}: {e}"))?;
        config.cooldown_path = Path::new(path)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(".planewatch-retry-after");
        if config.version != 1 {
            return Err(format!("unsupported config version {}", config.version));
        }
        if !(-90.0..=90.0).contains(&config.latitude)
            || !(-180.0..=180.0).contains(&config.longitude)
        {
            return Err("config latitude/longitude are out of range".into());
        }
        if config.query_radius_nm.is_some() {
            return Err("replace query_radius_nm with query_radius_km in the configuration".into());
        }
        if !(1..=463).contains(&config.query_radius_km) {
            return Err("query_radius_km must be between 1 and 463".into());
        }
        if config.latitude.abs() + (config.query_radius_km as f64 / 6371.0).to_degrees()
            > MERCATOR_LIMIT
        {
            return Err("The configured radius extends beyond the map's supported latitude".into());
        }
        validate_refresh_seconds(&config.api_key, config.refresh_seconds)?;
        if parse_clock(&config.pause_start).is_none() || parse_clock(&config.pause_end).is_none() {
            return Err("pause_start and pause_end must be HH:MM".into());
        }
        Ok(config)
    }

    fn center(&self) -> (f64, f64) {
        (self.latitude, self.longitude)
    }
}

#[derive(Clone)]
struct Aircraft {
    lat: f64,
    lon: f64,
    flight: String,
    has_callsign: bool,
    altitude_m: Option<i64>,
    speed_kmh: Option<u32>,
    track: Option<f64>,
    position_age: Option<f64>,
    aircraft_type: String,
    distance_km: f64,
    from: String,
    to: String,
}

fn distance_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (lat1, lon1) = (a.0.to_radians(), a.1.to_radians());
    let (lat2, lon2) = (b.0.to_radians(), b.1.to_radians());
    let dlat = lat2 - lat1;
    let dlon = lon2 - lon1;
    let h = (dlat / 2.0).sin().powi(2) + lat1.cos() * lat2.cos() * (dlon / 2.0).sin().powi(2);
    6371.0 * 2.0 * h.sqrt().asin()
}

fn readable_aircraft_type(code: &str) -> String {
    let code = code.trim().to_ascii_uppercase();
    if code.is_empty() {
        return "Flugzeugtyp unbekannt".into();
    }
    let model = match code.as_str() {
        "B37M" => "Boeing 737 MAX 7",
        "B38M" => "Boeing 737 MAX 8",
        "B39M" => "Boeing 737 MAX 9",
        "B3XM" => "Boeing 737 MAX 10",
        "B737" => "Boeing 737-700",
        "B738" => "Boeing 737-800",
        "B739" => "Boeing 737-900",
        "B744" => "Boeing 747-400",
        "B748" => "Boeing 747-8",
        "B77W" => "Boeing 777-300ER",
        "B788" => "Boeing 787-8",
        "B789" => "Boeing 787-9",
        "B78X" => "Boeing 787-10",
        "A318" => "Airbus A318",
        "A319" => "Airbus A319",
        "A320" => "Airbus A320",
        "A321" => "Airbus A321",
        "A20N" => "Airbus A320neo",
        "A21N" => "Airbus A321neo",
        "A332" => "Airbus A330-200",
        "A333" => "Airbus A330-300",
        "A359" => "Airbus A350-900",
        "A35K" => "Airbus A350-1000",
        "A388" => "Airbus A380",
        "C172" => "Cessna 172",
        "H135" => "Airbus H135",
        "H145" => "Airbus H145",
        _ => {
            return aircraft_type_record(&code)
                .map(|(name, _, _)| {
                    if let Some((maker, rest)) = name.split_once(' ') {
                        if maker.len() > 2 && maker.chars().all(|ch| !ch.is_ascii_lowercase()) {
                            let lower = maker.to_ascii_lowercase();
                            let mut chars = lower.chars();
                            let title = chars
                                .next()
                                .map(|ch| ch.to_ascii_uppercase())
                                .unwrap_or_default();
                            return format!("{}{} {}", title, chars.as_str(), rest);
                        }
                    }
                    name.clone()
                })
                .unwrap_or(code);
        }
    };
    model.into()
}

type AircraftTypeDb = HashMap<String, (String, String, String)>;

fn aircraft_type_record(code: &str) -> Option<&'static (String, String, String)> {
    static TYPES: OnceLock<AircraftTypeDb> = OnceLock::new();
    TYPES
        .get_or_init(|| {
            serde_json::from_str(include_str!("../assets/aircraft-types.json"))
                .expect("bundled aircraft type database")
        })
        .get(&code.trim().to_ascii_uppercase())
}

fn is_helicopter(code: &str) -> bool {
    let code = code.trim().to_ascii_uppercase();
    matches!(code.as_str(), "H135" | "H145")
        || aircraft_type_record(&code)
            .is_some_and(|(_, description, _)| description.starts_with('H'))
}

fn is_jet_airliner(code: &str) -> bool {
    aircraft_type_record(code).is_some_and(|(_, description, wake)| {
        description.starts_with('L')
            && description.ends_with('J')
            && matches!(wake.as_str(), "M" | "H" | "J")
    })
}

fn callsign_matches_designator(callsign: &str, designator: &str) -> bool {
    let callsign = callsign.trim().to_ascii_uppercase();
    callsign.strip_prefix(designator).is_some_and(|suffix| {
        suffix.is_empty() || suffix.starts_with(|ch: char| ch.is_ascii_digit())
    })
}

fn helicopter_service(callsign: &str, aircraft_type: &str) -> Option<&'static str> {
    if !is_helicopter(aircraft_type) {
        return None;
    }
    if ["PPH", "PHH"]
        .iter()
        .any(|designator| callsign_matches_designator(callsign, designator))
    {
        Some("Polizei")
    } else if ["CHX", "DRF", "ADAC"]
        .iter()
        .any(|designator| callsign_matches_designator(callsign, designator))
    {
        Some("Rettung")
    } else if callsign_matches_designator(callsign, "GAF") {
        Some("Militär")
    } else {
        None
    }
}

// Keep the quota cooldown next to the configuration so it survives app
// restarts and applies to both one-shot and automatic requests.
const FALLBACK_COOLDOWN: u64 = 24 * 60 * 60;

fn unix_now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| "System clock is invalid; refusing API requests".into())
}

fn retry_deadline(header: Option<&str>, now: u64) -> u64 {
    let deadline = header
        .and_then(|s| {
            let s = s.trim();
            if s.bytes().all(|b| b.is_ascii_digit()) && !s.is_empty() {
                // An unrepresentable delay must never become an early retry.
                Some(now.saturating_add(s.parse::<u64>().unwrap_or(u64::MAX)))
            } else {
                DateTime::parse_from_rfc2822(s)
                    .ok()
                    .and_then(|date| u64::try_from(date.timestamp()).ok())
            }
        })
        .unwrap_or_else(|| now.saturating_add(FALLBACK_COOLDOWN));
    deadline.max(now.saturating_add(120))
}

fn ensure_not_rate_limited(path: &Path) -> Result<(), String> {
    let now = unix_now()?;
    match fs::read_to_string(path) {
        Ok(contents) => {
            let deadline = contents
                .trim()
                .parse::<u64>()
                .map_err(|_| "Invalid saved rate-limit state; refusing API requests".to_string())?;
            if now < deadline {
                return Err(format!(
                    "adsb.lol rate limit: retry in at least {} seconds",
                    deadline - now
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!(
            "Cannot read rate-limit state; refusing API requests: {e}"
        )),
    }
}

fn persist_cooldown(path: &Path, deadline: u64) -> Result<(), String> {
    use std::io::Write;
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        writeln!(file, "{deadline}")?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(e) = result {
        // Do not remove an existing temporary file: it may belong to another run.
        return Err(format!(
            "Cannot persist rate limit; stopping automatic refresh: {e}"
        ));
    }
    Ok(())
}

fn check_rate_limit(
    response: reqwest::blocking::Response,
    path: &Path,
) -> Result<reqwest::blocking::Response, String> {
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let now = unix_now()?;
        let header = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|h| h.to_str().ok());
        let deadline = retry_deadline(header, now);
        persist_cooldown(path, deadline)?;
        return Err(format!(
            "adsb.lol rate limit: retry in at least {} seconds",
            deadline - now
        ));
    }
    Ok(response)
}

struct AircraftSnapshot {
    planes: Vec<Aircraft>,
    observed_at: Instant,
    fetched: DateTime<Local>,
}

fn live_aircraft(config: &Config) -> Result<AircraftSnapshot, String> {
    ensure_not_rate_limited(&config.cooldown_path)?;
    let center = config.center();
    let url = format!(
        "https://api.adsb.lol/v2/point/{}/{}/{}",
        center.0,
        center.1,
        query_radius_nautical_miles(config.query_radius_km)
    );
    let client = Client::builder()
        .user_agent("PlaneWatch/0.1 (Kindle aircraft dashboard)")
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = client.get(url);
    if !config.api_key.trim().is_empty() {
        request = request.header("x-api-key", config.api_key.trim());
    }
    let response = request
        .send()
        .map_err(|e| format!("adsb.lol request failed: {e}"))?;
    let data: serde_json::Value = check_rate_limit(response, &config.cooldown_path)?
        .error_for_status()
        .map_err(|e| format!("adsb.lol request failed (check key/quota): {e}"))?
        .json()
        .map_err(|e| format!("invalid adsb.lol response: {e}"))?;
    let observed_at = Instant::now();
    let fetched = Local::now();

    let aircraft = data["ac"]
        .as_array()
        .ok_or("invalid adsb.lol response: missing aircraft list")?;
    let mut planes: Vec<_> = aircraft
        .iter()
        .filter_map(|plane| {
            let lat = plane["lat"].as_f64()?;
            let lon = plane["lon"].as_f64()?;
            let callsign = plane["flight"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let flight = callsign
                .unwrap_or(plane["hex"].as_str().unwrap_or("UNKNOWN"))
                .trim()
                .to_string();
            let altitude_m = plane["alt_baro"]
                .as_i64()
                .map(|feet| (feet as f64 * 0.3048).round() as i64);
            Some(Aircraft {
                lat,
                lon,
                flight,
                has_callsign: callsign.is_some(),
                altitude_m,
                speed_kmh: plane["gs"]
                    .as_f64()
                    .filter(|v| *v >= 0.0)
                    .map(|knots| (knots * 1.852).round() as u32),
                track: plane["track"]
                    .as_f64()
                    .filter(|v| v.is_finite() && (0.0..360.0).contains(v)),
                position_age: plane["seen_pos"]
                    .as_f64()
                    .filter(|v| v.is_finite() && *v >= 0.0),
                aircraft_type: plane["t"].as_str().unwrap_or("").to_string(),
                distance_km: distance_km(center, (lat, lon)),
                from: "Unbekannt".into(),
                to: "Unbekannt".into(),
            })
        })
        .collect();
    planes.retain(|p| p.distance_km <= config.query_radius_km as f64);
    planes.sort_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    planes.truncate(8);

    // Callsign routes are standing data, not a guarantee of the current route.
    let route_request = serde_json::json!({
        "planes": planes.iter().filter(|p| p.has_callsign).map(|p| serde_json::json!({
            "callsign": p.flight, "lat": p.lat, "lng": p.lon
        })).collect::<Vec<_>>()
    });
    let batch_response = client
        .post("https://api.adsb.lol/api/0/routeset")
        .json(&route_request)
        .send();
    let batch = match batch_response {
        Ok(response) => check_rate_limit(response, &config.cooldown_path)?
            .error_for_status()
            .ok()
            .and_then(|response| response.json::<serde_json::Value>().ok()),
        Err(_) => None,
    };
    for plane in &mut planes {
        if !plane.has_callsign {
            continue;
        }
        let mut route = batch.as_ref().and_then(|v| route_for(v, &plane.flight));
        if route.is_none() {
            // Only simple callsigns can be used as path components.
            let callsign = plane.flight.to_ascii_uppercase();
            if (3..=16).contains(&callsign.len())
                && callsign.bytes().all(|b| b.is_ascii_alphanumeric())
            {
                let url = format!(
                    "https://vrs-standing-data.adsb.lol/routes/{}/{}.json",
                    &callsign[..2],
                    callsign
                );
                if let Ok(response) = client.get(url).timeout(Duration::from_secs(4)).send() {
                    route = check_rate_limit(response, &config.cooldown_path)?
                        .error_for_status()
                        .ok()
                        .and_then(|r| r.json::<serde_json::Value>().ok())
                        .and_then(|v| route_for(&v, &callsign));
                }
            }
        }
        if let Some((from, to)) = route {
            plane.from = from;
            plane.to = to;
        }
    }
    Ok(AircraftSnapshot {
        planes,
        observed_at,
        fetched,
    })
}

fn route_for(value: &serde_json::Value, callsign: &str) -> Option<(String, String)> {
    match value {
        serde_json::Value::Object(map) => {
            if map
                .get("callsign")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(callsign))
                && map.get("plausible").and_then(|v| v.as_bool()) != Some(false)
            {
                if let Some(airports) = map.get("_airports").and_then(|v| v.as_array()) {
                    let name = |v: &serde_json::Value| {
                        ["location", "iata", "icao", "name"]
                            .iter()
                            .find_map(|k| {
                                v.get(*k)
                                    .and_then(|x| x.as_str())
                                    .filter(|s| !s.trim().is_empty())
                            })
                            .map(str::to_string)
                    };
                    if airports.len() >= 2 {
                        if let (Some(from), Some(to)) =
                            (name(&airports[0]), name(&airports[airports.len() - 1]))
                        {
                            return Some((from, to));
                        }
                    }
                }
                let from = ["from", "origin", "departure"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(serde_json::Value::as_str));
                let to = ["to", "destination", "arrival"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(serde_json::Value::as_str));
                if let (Some(from), Some(to)) = (from, to) {
                    return Some((from.to_string(), to.to_string()));
                }
            }
            map.values().find_map(|v| route_for(v, callsign))
        }
        serde_json::Value::Array(items) => items.iter().find_map(|v| route_for(v, callsign)),
        _ => None,
    }
}

struct Ui {
    image: RgbImage,
    font: Font,
}

impl Ui {
    fn new() -> Self {
        Self {
            image: RgbImage::from_pixel(DW, DH, PAPER),
            font: Font::from_bytes(
                include_bytes!("../assets/Inter.ttf") as &[u8],
                FontSettings::default(),
            )
            .unwrap(),
        }
    }

    fn pixel(&mut self, x: i32, y: i32, color: Rgb<u8>) {
        if x >= 0 && y >= 0 && x < DW as i32 && y < DH as i32 {
            self.image.put_pixel(x as u32, y as u32, color);
        }
    }

    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgb<u8>) {
        for py in y..y + h {
            for px in x..x + w {
                self.pixel(px, py, color);
            }
        }
    }

    fn line(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32), color: Rgb<u8>) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for i in 0..=steps {
            self.pixel(
                x0 + (x1 - x0) * i / steps,
                y0 + (y1 - y0) * i / steps,
                color,
            );
        }
    }

    fn text(&mut self, value: &str, x: i32, baseline: i32, size: f32, color: Rgb<u8>, bold: bool) {
        // Two design pixels approximate Railwatch's three native pixels.
        let offsets = if bold { 2 } else { 1 };
        for weight in 0..offsets {
            let mut pen = x as f32 + weight as f32;
            for ch in value.chars() {
                let (m, bitmap) = self.font.rasterize(ch, size);
                let left = pen as i32 + m.xmin;
                let top = baseline - m.height as i32 - m.ymin;
                for py in 0..m.height {
                    for px in 0..m.width {
                        let a = bitmap[py * m.width + px] as u32;
                        if a > 0 {
                            let old = *self.image.get_pixel(
                                (left + px as i32).clamp(0, DW as i32 - 1) as u32,
                                (top + py as i32).clamp(0, DH as i32 - 1) as u32,
                            );
                            let mix =
                                |i| ((old[i] as u32 * (255 - a) + color[i] as u32 * a) / 255) as u8;
                            self.pixel(
                                left + px as i32,
                                top + py as i32,
                                Rgb([mix(0), mix(1), mix(2)]),
                            );
                        }
                    }
                }
                pen += m.advance_width;
            }
        }
    }

    fn right(&mut self, s: &str, right: i32, baseline: i32, size: f32, color: Rgb<u8>) {
        let width: f32 = s
            .chars()
            .map(|ch| self.font.metrics(ch, size).advance_width)
            .sum();
        self.text(s, right - width.ceil() as i32, baseline, size, color, false);
    }

    fn right_bold(&mut self, s: &str, right: i32, baseline: i32, size: f32, color: Rgb<u8>) {
        let width: f32 = s
            .chars()
            .map(|ch| self.font.metrics(ch, size).advance_width)
            .sum();
        self.text(s, right - width.ceil() as i32, baseline, size, color, true);
    }

    fn fit_label(&self, value: &str, max_width: f32, maximum: f32, minimum: f32) -> (String, f32) {
        let width = |s: &str, size| {
            s.chars()
                .map(|ch| self.font.metrics(ch, size).advance_width)
                .sum::<f32>()
        };
        let mut size = maximum;
        while size > minimum && width(value, size) > max_width {
            size -= 1.0;
        }
        let mut text = value.to_string();
        if width(&text, size) > max_width {
            while !text.is_empty() && width(&format!("{text}…"), size) > max_width {
                text.pop();
            }
            text.push('…');
        }
        (text, size)
    }

    fn flight_label(
        &mut self,
        cx: i32,
        cy: i32,
        flight: &str,
        occupied: &mut Vec<(i32, i32, i32, i32)>,
    ) {
        let label: String = flight.chars().take(12).collect();
        let text_width: f32 = label
            .chars()
            .map(|ch| self.font.metrics(ch, 15.0).advance_width)
            .sum();
        let width = (text_width.ceil() as i32 + 18).max(56);
        let x = (cx - width / 2).clamp(MAP.0 + 2, MAP.2 - width - 2);
        let y = cy - 48;
        if y < MAP.1 + 2 {
            return;
        }
        let bounds = (x - 3, y - 3, x + width + 3, y + 31);
        if occupied
            .iter()
            .any(|&(l, t, r, b)| bounds.0 < r && bounds.2 > l && bounds.1 < b && bounds.3 > t)
        {
            return;
        }
        occupied.push(bounds);
        self.rect(x, y, width, 25, PAPER);
        self.line((x, y), (x + width - 1, y), INK);
        self.line((x, y), (x, y + 24), INK);
        self.line((x + width - 1, y), (x + width - 1, y + 24), INK);
        self.line((x, y + 24), (x + width - 1, y + 24), INK);
        let tip = cx.clamp(x + 7, x + width - 8);
        for dy in 0..5 {
            self.line(
                (tip - 5 + dy, y + 25 + dy),
                (tip + 5 - dy, y + 25 + dy),
                INK,
            );
        }
        self.text(
            &label,
            x + (width - text_width.ceil() as i32) / 2,
            y + 18,
            15.0,
            INK,
            true,
        );
    }

    fn airplane(&mut self, cx: i32, cy: i32, size: u32, heading: f32, kind: &str, clip_map: bool) {
        // All bundled silhouettes face north; track is clockwise from north.
        let bytes: &[u8] = match kind {
            "jet" => include_bytes!("../assets/airliner.png"),
            "helicopter" => include_bytes!("../assets/helicopter.png"),
            "location" => include_bytes!("../assets/location.png"),
            _ => include_bytes!("../assets/airplane.png"),
        };
        let source = image::load_from_memory(bytes)
            .expect("bundled aircraft icon")
            .to_rgba8();
        let icon = image::imageops::resize(&source, size, size, FilterType::Lanczos3);
        let angle = heading.to_radians();
        let (sin, cos) = angle.sin_cos();
        let center = (size as f32 - 1.0) / 2.0;
        let radius = (size as f32 * std::f32::consts::SQRT_2 / 2.0).ceil() as i32;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                let (x, y) = (cx + dx, cy + dy);
                if x < 0
                    || y < 0
                    || x >= DW as i32
                    || y >= DH as i32
                    || (clip_map && (x < MAP.0 || x >= MAP.2 || y < MAP.1 || y >= MAP.3))
                {
                    continue;
                }
                let sx = (cos * dx as f32 + sin * dy as f32 + center).round() as i32;
                let sy = (-sin * dx as f32 + cos * dy as f32 + center).round() as i32;
                if sx < 0 || sy < 0 || sx >= size as i32 || sy >= size as i32 {
                    continue;
                }
                let alpha = icon.get_pixel(sx as u32, sy as u32)[3] as u32;
                let bg = *self.image.get_pixel(x as u32, y as u32);
                let blend =
                    |i| ((bg[i] as u32 * (255 - alpha) + INK[i] as u32 * alpha) / 255) as u8;
                self.pixel(x, y, Rgb([blend(0), blend(1), blend(2)]));
            }
        }
    }
}

fn battery_percentage() -> Option<u8> {
    [
        "/sys/devices/system/wario_battery/wario_battery0/battery_capacity",
        "/sys/devices/system/yoshi_battery/yoshi_battery0/battery_capacity",
    ]
    .iter()
    .find_map(|path| {
        fs::read_to_string(path)
            .ok()
            .and_then(|value| value.trim().parse::<u8>().ok())
            .filter(|value| *value <= 100)
    })
    .or_else(|| {
        std::process::Command::new("gasgauge-info")
            .arg("-c")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|output| output.trim().trim_end_matches('%').parse::<u8>().ok())
            .filter(|value| *value <= 100)
    })
}

fn world_px(lat: f64, lon: f64, zoom: u32) -> (f64, f64) {
    let n = (1u64 << zoom) as f64;
    let x = (lon + 180.0) / 360.0 * n * TILE as f64;
    let lat = lat.to_radians();
    let y =
        (1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * n * TILE as f64;
    (x, y)
}

fn map_offset(center: (f64, f64), position: (f64, f64), zoom: u32) -> (f64, f64) {
    let (cx, cy) = world_px(center.0, center.1, zoom);
    let (x, y) = world_px(position.0, position.1, zoom);
    let world = (1u64 << zoom) as f64 * TILE as f64;
    (
        (x - cx + world / 2.0).rem_euclid(world) - world / 2.0,
        y - cy,
    )
}

fn radius_point(center: (f64, f64), radius_km: f64, bearing: f64) -> (f64, f64) {
    let lat = center.0.to_radians();
    let lon = center.1.to_radians();
    let d = radius_km / 6371.0;
    let result_lat = (lat.sin() * d.cos() + lat.cos() * d.sin() * bearing.cos()).asin();
    let result_lon =
        lon + (bearing.sin() * d.sin() * lat.cos()).atan2(d.cos() - lat.sin() * result_lat.sin());
    (
        result_lat.to_degrees(),
        (result_lon.to_degrees() + 180.0).rem_euclid(360.0) - 180.0,
    )
}

fn zoom_for_radius(center: (f64, f64), radius_km: f64) -> u32 {
    let half_w = (MAP.2 - MAP.0) as f64 / 2.0 - 24.0;
    let half_h = (MAP.3 - MAP.1) as f64 / 2.0 - 24.0;
    (0..=18)
        .rev()
        .find(|&zoom| {
            (0..72).all(|i| {
                let bearing = i as f64 * std::f64::consts::TAU / 72.0;
                let point = radius_point(center, radius_km, bearing);
                let (x, y) = map_offset(center, point, zoom);
                x.abs() <= half_w && y.abs() <= half_h
            })
        })
        .unwrap_or(0)
}

fn fetch_basemap(ui: &mut Ui, center: (f64, f64), zoom: u32) -> Result<(), String> {
    let (left, top, right, bottom) = MAP;
    let mw = (right - left) as u32;
    let mh = (bottom - top) as u32;
    let (cx, cy) = world_px(center.0, center.1, zoom);
    let (ox, oy) = (cx - mw as f64 / 2.0, cy - mh as f64 / 2.0);
    let min_x = (ox / TILE as f64).floor() as i64;
    let min_y = (oy / TILE as f64).floor() as i64;
    let max_x = ((ox + mw as f64) / TILE as f64).floor() as i64;
    let max_y = ((oy + mh as f64) / TILE as f64).floor() as i64;
    let client = Client::builder()
        .user_agent("PlaneWatch/0.1 (Kindle aircraft dashboard preview)")
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let mut mosaic = RgbImage::from_pixel(
        (max_x - min_x + 1) as u32 * TILE,
        (max_y - min_y + 1) as u32 * TILE,
        Rgb([238, 239, 235]),
    );
    for ty in min_y..=max_y {
        for tx in min_x..=max_x {
            let count = 1i64 << zoom;
            if !(0..count).contains(&ty) {
                continue;
            }
            let tile_x = tx.rem_euclid(count);
            let url = format!("https://tile.openstreetmap.de/{zoom}/{tile_x}/{ty}.png");
            let response = client
                .get(url)
                .send()
                .map_err(|e| format!("map tile request failed: {e}"))?
                .error_for_status()
                .map_err(|e| format!("map tile request failed: {e}"))?;
            let bytes = response.bytes().map_err(|e| e.to_string())?;
            let tile = image::load_from_memory(&bytes)
                .map_err(|e| format!("invalid map tile: {e}"))?
                .to_rgb8();
            image::imageops::replace(
                &mut mosaic,
                &tile,
                (tx - min_x) * TILE as i64,
                (ty - min_y) * TILE as i64,
            );
        }
    }
    let sx = (ox - min_x as f64 * TILE as f64).round() as u32;
    let sy = (oy - min_y as f64 * TILE as f64).round() as u32;
    let crop = image::imageops::crop_imm(&mosaic, sx, sy, mw, mh).to_image();
    image::imageops::replace(&mut ui.image, &crop, left as i64, top as i64);
    Ok(())
}

const MAX_ESTIMATE_SECONDS: f64 = 120.0;

struct DashboardScene {
    snapshot: AircraftSnapshot,
    background: RgbImage,
    center: (f64, f64),
    zoom: u32,
}

fn estimated_position(plane: &Aircraft, elapsed: f64) -> Option<(f64, f64)> {
    let (heading, speed, age) = (plane.track?, plane.speed_kmh?, plane.position_age?);
    if speed == 0 || age > MAX_ESTIMATE_SECONDS {
        return None;
    }
    let seconds = (age + elapsed.max(0.0)).min(MAX_ESTIMATE_SECONDS);
    Some(radius_point(
        (plane.lat, plane.lon),
        speed as f64 * seconds / 3600.0,
        heading.to_radians(),
    ))
}

fn render(
    path: &str,
    config: Option<&Config>,
    empty_preview: bool,
    cache: &mut Option<DashboardScene>,
    refresh: bool,
) -> Result<(), String> {
    let center = if let Some(config) = config {
        config.center()
    } else {
        CENTER
    };
    let radius_km = config.map(|c| c.query_radius_km).unwrap_or(15);
    let zoom = zoom_for_radius(center, radius_km as f64);
    if refresh || cache.is_none() {
        let snapshot = if let Some(config) = config {
            live_aircraft(config)?
        } else if empty_preview {
            AircraftSnapshot {
                planes: Vec::new(),
                fetched: Local::now(),
                observed_at: Instant::now(),
            }
        } else {
            let planes = vec![
                Aircraft {
                    lat: 53.1267,
                    lon: 8.7463,
                    flight: "PW 172".into(),
                    has_callsign: true,
                    altitude_m: Some(900),
                    speed_kmh: Some(190),
                    track: Some(35.0),
                    position_age: None,
                    aircraft_type: "C172".into(),
                    distance_km: distance_km(CENTER, (53.1267, 8.7463)),
                    from: "Bremen".into(),
                    to: "Hamburg".into(),
                },
                Aircraft {
                    lat: 53.0467,
                    lon: 8.8763,
                    flight: "PW 320".into(),
                    has_callsign: true,
                    altitude_m: Some(7800),
                    speed_kmh: Some(780),
                    track: Some(225.0),
                    position_age: None,
                    aircraft_type: "A320".into(),
                    distance_km: distance_km(CENTER, (53.0467, 8.8763)),
                    from: "Frankfurt".into(),
                    to: "Bremen".into(),
                },
                Aircraft {
                    lat: 53.1487,
                    lon: 8.8323,
                    flight: "PW 747".into(),
                    has_callsign: true,
                    altitude_m: Some(9800),
                    speed_kmh: Some(900),
                    track: Some(150.0),
                    position_age: None,
                    aircraft_type: "B748".into(),
                    distance_km: distance_km(CENTER, (53.1487, 8.8323)),
                    from: "London".into(),
                    to: "Bremen".into(),
                },
                Aircraft {
                    lat: 53.0707,
                    lon: 8.8053,
                    flight: "PPH93".into(),
                    has_callsign: true,
                    altitude_m: Some(300),
                    speed_kmh: Some(180),
                    track: Some(0.0),
                    position_age: None,
                    aircraft_type: "H145".into(),
                    distance_km: distance_km(CENTER, (53.0707, 8.8053)),
                    from: "Unbekannt".into(),
                    to: "Unbekannt".into(),
                },
            ];
            AircraftSnapshot {
                planes,
                fetched: Local::now(),
                observed_at: Instant::now(),
            }
        };
        let background = match cache.as_ref() {
            Some(scene) if scene.center == center && scene.zoom == zoom => scene.background.clone(),
            _ => {
                let mut canvas = Ui::new();
                fetch_basemap(&mut canvas, center, zoom)?;
                canvas.image
            }
        };
        *cache = Some(DashboardScene {
            snapshot,
            background,
            center,
            zoom,
        });
    }
    let scene = cache.as_ref().expect("scene initialized");
    let elapsed = scene.snapshot.observed_at.elapsed().as_secs_f64();
    let mut planes = scene.snapshot.planes.clone();
    if config.is_some() {
        for plane in &mut planes {
            if let Some((lat, lon)) = estimated_position(plane, elapsed) {
                plane.lat = lat;
                plane.lon = lon;
                plane.distance_km = distance_km(center, (lat, lon));
            }
        }
    }
    let fetched = scene.snapshot.fetched;
    let mut c = Ui::new();
    c.image = scene.background.clone();
    c.text("Flugradar", 33, 47, 33.0, INK, true);
    c.airplane(548, 65, 40, 0.0, "jet", false);
    c.text(
        &format!(
            "{}  ·  {} km",
            config.map(|c| c.name.as_str()).unwrap_or("Bremen"),
            radius_km
        ),
        33,
        81,
        21.0,
        Rgb([80, 80, 80]),
        false,
    );
    c.rect(33, 101, 533, 2, Rgb([60, 60, 60]));
    // Increase map contrast independently of the rest of the interface.
    for y in MAP.1..MAP.3 {
        for x in MAP.0..MAP.2 {
            let p = c.image.get_pixel_mut(x as u32, y as u32);
            let gray = (p[0] as i32 * 30 + p[1] as i32 * 59 + p[2] as i32 * 11) / 100;
            let ink = (245 + (gray - 245) * 3 / 2).clamp(0, 245) as u8;
            *p = Rgb([ink, ink, ink]);
        }
    }
    let map_xy = |lat: f64, lon: f64| {
        let (x, y) = map_offset(center, (lat, lon), zoom);
        (
            (MAP.0 as f64 + (MAP.2 - MAP.0) as f64 / 2.0 + x).round() as i32,
            (MAP.1 as f64 + (MAP.3 - MAP.1) as f64 / 2.0 + y).round() as i32,
        )
    };
    let home = map_xy(center.0, center.1);
    for plane in &planes {
        let p = map_xy(plane.lat, plane.lon);
        if p.0 < MAP.0 || p.0 >= MAP.2 || p.1 < MAP.1 || p.1 >= MAP.3 {
            continue;
        }
        if is_helicopter(&plane.aircraft_type) {
            c.airplane(
                p.0,
                p.1,
                30,
                plane.track.unwrap_or(0.0) as f32,
                "helicopter",
                true,
            );
        } else {
            let size = if aircraft_type_record(&plane.aircraft_type)
                .is_some_and(|(_, _, wake)| matches!(wake.as_str(), "H" | "J"))
            {
                40
            } else if is_jet_airliner(&plane.aircraft_type) {
                32
            } else {
                26
            };
            let kind = if is_jet_airliner(&plane.aircraft_type) {
                "jet"
            } else {
                "plane"
            };
            c.airplane(
                p.0,
                p.1,
                size,
                plane.track.unwrap_or(0.0) as f32,
                kind,
                true,
            );
        }
    }
    c.airplane(home.0, home.1 - 15, 30, 0.0, "location", true);
    // Draw nearest callsigns first and omit labels that would overlap.
    let mut label_planes: Vec<_> = planes.iter().collect();
    label_planes.sort_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    let mut occupied = vec![(home.0 - 20, home.1 - 35, home.0 + 20, home.1 + 5)];
    for plane in label_planes {
        let p = map_xy(plane.lat, plane.lon);
        if p.0 >= MAP.0 && p.0 < MAP.2 && p.1 >= MAP.1 && p.1 < MAP.3 {
            c.flight_label(p.0, p.1, &plane.flight, &mut occupied);
        }
    }
    if config.is_some() && !planes.is_empty() {
        let moving = scene
            .snapshot
            .planes
            .iter()
            .any(|p| estimated_position(p, 0.0).is_some());
        let still_moving = scene.snapshot.planes.iter().any(|p| {
            estimated_position(p, 0.0).is_some()
                && p.position_age.unwrap_or(MAX_ESTIMATE_SECONDS) + elapsed < MAX_ESTIMATE_SECONDS
        });
        let label = if elapsed >= MAX_ESTIMATE_SECONDS || (moving && !still_moving) {
            Some("Positionen veraltet")
        } else if moving {
            Some("Positionen geschätzt")
        } else {
            None
        };
        if let Some(label) = label {
            c.text(label, 33, 495, 12.0, Rgb([70, 70, 70]), false);
        }
    }
    c.rect(33, 507, 533, 1, Rgb([150, 150, 150]));
    let nearest = planes
        .iter()
        .min_by(|a, b| a.distance_km.total_cmp(&b.distance_km));
    if let Some(plane) = nearest {
        c.text("NÄCHSTES FLUGZEUG", 33, 531, 20.0, INK, false);
        c.text(&plane.flight, 33, 563, 27.0, INK, true);
        let (aircraft_type, type_size) = c.fit_label(
            &readable_aircraft_type(&plane.aircraft_type),
            240.0,
            20.0,
            15.0,
        );
        c.text(&aircraft_type, 33, 590, type_size, INK, false);
        let distance = format!("{:.1} km", plane.distance_km).replace('.', ",");
        let altitude = plane
            .altitude_m
            .map(|m| format!("{m} m"))
            .unwrap_or_else(|| "unbekannt".into());
        let speed = plane
            .speed_kmh
            .map(|v| format!("{v} km/h"))
            .unwrap_or_else(|| "unbekannt".into());
        c.right(&format!("Entfernung: {distance}"), 566, 545, 19.0, INK);
        c.right(&format!("Höhe: {altitude}"), 566, 570, 19.0, INK);
        c.right(&format!("Geschwindigkeit: {speed}"), 566, 595, 19.0, INK);
        c.rect(33, 607, 533, 1, Rgb([150, 150, 150]));
        let route_available = plane.from != "Unbekannt" && plane.to != "Unbekannt";
        if route_available {
            c.text("VON", 33, 640, 18.0, Rgb([70, 70, 70]), false);
            let (from, from_size) = c.fit_label(&plane.from, 245.0, 35.0, 21.0);
            let (to, to_size) = c.fit_label(&plane.to, 245.0, 35.0, 21.0);
            c.text(&from, 33, 681, from_size, INK, true);
            c.right("NACH", 566, 640, 18.0, Rgb([70, 70, 70]));
            c.right_bold(&to, 566, 681, to_size, INK);
        } else {
            let (label, value) = match helicopter_service(&plane.flight, &plane.aircraft_type) {
                Some(service) => ("EINSATZ", service),
                None => ("ROUTE", "Keine Daten"),
            };
            let (value, value_size) = c.fit_label(value, 533.0, 35.0, 21.0);
            c.text(label, 33, 640, 18.0, Rgb([70, 70, 70]), false);
            c.text(&value, 33, 681, value_size, INK, true);
        }
    } else {
        c.text("Keine Flugzeuge in der Nähe", 33, 550, 21.0, INK, false);
    }
    c.text(
        &format!("Datenstand {}", fetched.format("%H:%M")),
        33,
        757,
        19.0,
        Rgb([85, 85, 85]),
        false,
    );
    if let Some(percent) = battery_percentage() {
        let value = format!("{percent}%");
        c.right(&value, 566, 757, 19.0, Rgb([85, 85, 85]));
        let value_width: f32 = value
            .chars()
            .map(|ch| c.font.metrics(ch, 19.0).advance_width)
            .sum();
        let x = 566 - value_width.ceil() as i32 - 34;
        // Same horizontal battery outline and inset charge bar as Railwatch.
        c.line((x + 3, 744), (x + 23, 744), Rgb([85, 85, 85]));
        c.line((x + 3, 760), (x + 23, 760), Rgb([85, 85, 85]));
        c.line((x + 1, 746), (x + 1, 758), Rgb([85, 85, 85]));
        c.line((x + 25, 746), (x + 25, 758), Rgb([85, 85, 85]));
        c.line((x + 28, 749), (x + 28, 755), Rgb([85, 85, 85]));
        let fill = i32::from(percent) * 18 / 100;
        if fill > 0 {
            c.rect(x + 4, 748, fill, 9, Rgb([85, 85, 85]));
        }
    }
    c.text(
        "Daten: adsb.lol · © OpenStreetMap contributors",
        33,
        779,
        13.3,
        Rgb([85, 85, 85]),
        false,
    );
    c.text(
        "Flugzeugtypen: Mictronics Aircraft Database (ODC-BY)",
        33,
        795,
        13.3,
        Rgb([85, 85, 85]),
        false,
    );
    let scaled = image::imageops::resize(&c.image, W, H, FilterType::Lanczos3);
    scaled
        .save(path)
        .map_err(|e| format!("could not save preview: {e}"))?;
    Ok(())
}

fn display_dashboard(path: &str) {
    let mut command = std::process::Command::new("/mnt/us/libkh/bin/fbink");
    command.args(["-q", "-c"]);
    if Path::new("/mnt/us/extensions/PlaneWatch/kindle4").exists() {
        command.args(["-g", "w=-2,h=-2,halign=CENTER"]);
    }
    match command.args(["-i", path]).status() {
        Ok(status) if status.success() => {}
        Ok(status) => eprintln!("FBInk failed: {status}"),
        Err(error) => eprintln!("FBInk failed: {error}"),
    }
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let daemon = args.first().map(String::as_str) == Some("--run");
    let live = args.first().map(String::as_str) == Some("--live") || daemon;
    let empty_preview = args.first().map(String::as_str) == Some("--preview-empty");
    if !live && !empty_preview && args.first().map(String::as_str) != Some("--preview") {
        eprintln!("Usage: planewatch --preview|--preview-empty|--live [output.png] [config.json]");
        std::process::exit(2);
    }
    let path = args.get(1).map(String::as_str).unwrap_or("preview.png");
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let config = if live {
        let config_path = args
            .get(2)
            .map(String::as_str)
            .unwrap_or("config.local.json");
        match Config::load(config_path) {
            Ok(config) => Some(config),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };
    if daemon {
        let config = config.as_ref().expect("live mode configuration");
        let start = parse_clock(&config.pause_start).unwrap();
        let end = parse_clock(&config.pause_end).unwrap();
        let mut next_fetch = Instant::now();
        let mut next_redraw = Instant::now();
        let mut cache: Option<DashboardScene> = None;
        let mut final_estimate_drawn = false;
        let mut was_paused = false;
        loop {
            let now = Local::now();
            let paused = paused_at(now.hour() * 60 + now.minute(), start, end);
            if paused {
                was_paused = true;
            } else {
                if was_paused {
                    next_fetch = Instant::now();
                    was_paused = false;
                }
                if Instant::now() >= next_fetch {
                    match render(path, Some(config), false, &mut cache, true) {
                        Ok(()) => {
                            display_dashboard(path);
                            final_estimate_drawn = false;
                            next_redraw = Instant::now() + Duration::from_secs(10);
                        }
                        Err(error) => {
                            eprintln!("Refresh failed: {error}");
                            if error.starts_with("Cannot persist rate limit")
                                || error.starts_with("System clock is invalid")
                            {
                                eprintln!(
                                    "Automatic refresh stopped to avoid repeated rate-limit hits."
                                );
                                std::process::exit(1);
                            }
                        }
                    }
                    next_fetch = Instant::now() + Duration::from_secs(config.refresh_seconds);
                }
                if Instant::now() >= next_redraw {
                    let (moving, still_moving) = cache
                        .as_ref()
                        .map(|scene| {
                            let elapsed = scene.snapshot.observed_at.elapsed().as_secs_f64();
                            let moving = scene
                                .snapshot
                                .planes
                                .iter()
                                .any(|p| estimated_position(p, 0.0).is_some());
                            let active = scene.snapshot.planes.iter().any(|p| {
                                estimated_position(p, 0.0).is_some()
                                    && p.position_age.unwrap_or(MAX_ESTIMATE_SECONDS) + elapsed
                                        < MAX_ESTIMATE_SECONDS
                            });
                            (moving, active)
                        })
                        .unwrap_or((false, false));
                    if moving && (still_moving || !final_estimate_drawn) {
                        match render(path, Some(config), false, &mut cache, false) {
                            Ok(()) => display_dashboard(path),
                            Err(error) => eprintln!("Local redraw failed: {error}"),
                        }
                        if !still_moving {
                            final_estimate_drawn = true;
                        }
                    }
                    next_redraw = Instant::now() + Duration::from_secs(10);
                }
            }
            std::thread::sleep(Duration::from_secs(10));
        }
    }
    if let Err(e) = render(path, config.as_ref(), empty_preview, &mut None, true) {
        eprintln!("Could not render preview: {e}");
        std::process::exit(1);
    }
    println!("Rendered {path} (758 × 1024, Rust renderer, real map tiles)");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_aircraft() -> Aircraft {
        Aircraft {
            lat: 53.0,
            lon: 8.0,
            flight: "TEST1".into(),
            has_callsign: true,
            altitude_m: Some(9000),
            speed_kmh: Some(900),
            track: Some(90.0),
            position_age: Some(5.0),
            aircraft_type: "A320".into(),
            distance_km: 0.0,
            from: "A".into(),
            to: "B".into(),
        }
    }

    #[test]
    fn prediction_uses_track_and_speed_and_stops_after_two_minutes() {
        let mut plane = sample_aircraft();
        let position = estimated_position(&plane, 55.0).unwrap();
        assert!((distance_km((plane.lat, plane.lon), position) - 15.0).abs() < 0.01);
        assert!(position.1 > plane.lon);
        assert!((position.0 - plane.lat).abs() < 0.01);
        assert_eq!(
            estimated_position(&plane, 115.0),
            estimated_position(&plane, 600.0)
        );
        plane.track = None;
        assert!(estimated_position(&plane, 10.0).is_none());
        plane.track = Some(90.0);
        plane.position_age = None;
        assert!(estimated_position(&plane, 10.0).is_none());
        plane.position_age = Some(121.0);
        assert!(estimated_position(&plane, 10.0).is_none());
        plane.position_age = Some(0.0);
        plane.speed_kmh = None;
        assert!(estimated_position(&plane, 10.0).is_none());
    }

    #[test]
    fn local_redraw_works_when_network_access_is_rate_limited() {
        let dir = std::env::temp_dir().join(format!(
            "planewatch-redraw-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let cooldown = dir.join("cooldown");
        persist_cooldown(&cooldown, unix_now().unwrap() + 3600).unwrap();
        let mut config: Config =
            serde_json::from_str(include_str!("../config.example.json")).unwrap();
        config.cooldown_path = cooldown.clone();
        let mut cache = Some(DashboardScene {
            snapshot: AircraftSnapshot {
                planes: vec![sample_aircraft()],
                observed_at: Instant::now(),
                fetched: Local::now(),
            },
            background: RgbImage::from_pixel(DW, DH, PAPER),
            center: config.center(),
            zoom: zoom_for_radius(config.center(), config.query_radius_km as f64),
        });
        let output = dir.join("redraw.png");
        assert!(render(
            output.to_str().unwrap(),
            Some(&config),
            false,
            &mut cache,
            false
        )
        .is_ok());
        assert!(output.is_file());
        assert!(ensure_not_rate_limited(&cooldown).is_err());
        fs::remove_file(output).unwrap();
        fs::remove_file(cooldown).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn keyless_refresh_respects_minimum_interval() {
        assert!(validate_refresh_seconds("", 179).is_err());
        assert!(validate_refresh_seconds("   ", 120).is_err());
        assert!(validate_refresh_seconds("", 180).is_ok());
        assert!(validate_refresh_seconds("example-key", 120).is_ok());
        assert!(validate_refresh_seconds("example-key", 119).is_err());
        assert_eq!(default_refresh_seconds(), 180);
    }

    #[test]
    fn displays_known_aircraft_types_without_guessing_unknowns() {
        assert_eq!(readable_aircraft_type(" B38M "), "Boeing 737 MAX 8");
        assert_eq!(readable_aircraft_type("a20n"), "Airbus A320neo");
        assert_eq!(readable_aircraft_type("H145"), "Airbus H145");
        assert_eq!(readable_aircraft_type("BCS3"), "Airbus A220-300");
        assert_eq!(readable_aircraft_type("BCS1"), "Airbus A220-100");
        assert_eq!(readable_aircraft_type("BXYZ"), "BXYZ");
        assert!(is_jet_airliner("B38M"));
        assert!(is_jet_airliner("BCS3"));
        assert!(!is_jet_airliner("C172"));
        assert!(is_helicopter("A109"));
        assert!(!is_helicopter("HA4T"));
    }

    #[test]
    fn identifies_helicopter_service_only_from_known_callsign_designators() {
        assert_eq!(helicopter_service("PPH93", "H145"), Some("Polizei"));
        assert_eq!(helicopter_service("phh7", "EC35"), Some("Polizei"));
        assert_eq!(helicopter_service("CHX11", "H145"), Some("Rettung"));
        assert_eq!(helicopter_service("DRF27", "EC35"), Some("Rettung"));
        assert_eq!(helicopter_service("ADAC1", "H135"), Some("Rettung"));
        assert_eq!(helicopter_service("GAF01", "H145"), Some("Militär"));
        assert_eq!(helicopter_service("PPH93", "A320"), None);
        assert_eq!(helicopter_service("PPHABC", "H145"), None);
        assert_eq!(helicopter_service("UNKNOWN", "H145"), None);
    }

    #[test]
    fn configured_radius_fits_map_at_multiple_locations() {
        for (center, radius) in [
            ((53.0793, 8.8017), 20.0),
            ((53.0793, 8.8017), 80.0),
            ((0.0, 179.9), 463.0),
            ((80.0, -179.9), 80.0),
        ] {
            let zoom = zoom_for_radius(center, radius);
            for i in 0..3600 {
                let point = radius_point(center, radius, i as f64 * std::f64::consts::TAU / 3600.0);
                let (x, y) = map_offset(center, point, zoom);
                assert!(x.abs() < (MAP.2 - MAP.0) as f64 / 2.0 - 20.0);
                assert!(y.abs() < (MAP.3 - MAP.1) as f64 / 2.0 - 20.0);
            }
        }
        assert!(
            zoom_for_radius((53.0793, 8.8017), 80.0) < zoom_for_radius((53.0793, 8.8017), 20.0)
        );
    }

    #[test]
    fn retry_after_supports_seconds_dates_and_safe_fallback() {
        let now = 1_767_225_600;
        assert_eq!(retry_deadline(Some("3600"), now), now + 3600);
        assert_eq!(retry_deadline(Some("0"), now), now + 120);
        assert_eq!(retry_deadline(None, now), now + FALLBACK_COOLDOWN);
        assert_eq!(
            retry_deadline(Some("invalid"), now),
            now + FALLBACK_COOLDOWN
        );
        assert_eq!(
            retry_deadline(Some("999999999999999999999999999999"), now),
            u64::MAX
        );
        let date = DateTime::parse_from_rfc2822("Thu, 01 Jan 2026 01:00:00 GMT")
            .unwrap()
            .timestamp() as u64;
        assert_eq!(
            retry_deadline(Some("Thu, 01 Jan 2026 01:00:00 GMT"), now),
            date
        );
    }

    #[test]
    fn cooldown_survives_reload_and_rejects_bad_state() {
        let dir = std::env::temp_dir().join(format!(
            "planewatch-cooldown-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cooldown");
        assert!(ensure_not_rate_limited(&path).is_ok());
        persist_cooldown(&path, unix_now().unwrap() + 3600).unwrap();
        assert!(ensure_not_rate_limited(&path)
            .unwrap_err()
            .contains("rate limit"));
        fs::write(&path, "corrupt").unwrap();
        assert!(ensure_not_rate_limited(&path).is_err());
        fs::write(&path, "1").unwrap();
        assert!(ensure_not_rate_limited(&path).is_ok());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn response_429_persists_retry_after() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let dir = std::env::temp_dir().join(format!(
            "planewatch-429-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cooldown");
        let response = Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{address}"))
            .send()
            .unwrap();
        assert!(check_rate_limit(response, &path).is_err());
        assert!(ensure_not_rate_limited(&path).is_err());
        let deadline: u64 = fs::read_to_string(&path).unwrap().trim().parse().unwrap();
        assert!(deadline >= unix_now().unwrap() + 3598);
        server.join().unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn query_radius_rounds_up_to_cover_kilometres() {
        assert_eq!(query_radius_nautical_miles(1), 1);
        assert_eq!(query_radius_nautical_miles(10), 6);
        assert_eq!(query_radius_nautical_miles(40), 22);
        assert_eq!(query_radius_nautical_miles(463), 250);
    }

    #[test]
    fn example_config_uses_kilometres() {
        let config: Config = serde_json::from_str(include_str!("../config.example.json")).unwrap();
        assert_eq!(config.query_radius_km, 15);
        assert!(config.query_radius_nm.is_none());
    }

    #[test]
    fn reads_routes_from_standing_data_and_batch() {
        let route = serde_json::json!({"callsign":"EJU38WC", "_airports":[
            {"location":"Rovaniemi", "iata":"RVN"},
            {"location":"Lyon", "iata":"LYS"}
        ]});
        assert_eq!(
            route_for(&route, "EJU38WC"),
            Some(("Rovaniemi".into(), "Lyon".into()))
        );
        assert_eq!(
            route_for(&serde_json::json!([route.clone()]), "EJU38WC"),
            Some(("Rovaniemi".into(), "Lyon".into()))
        );
        assert_eq!(route_for(&route, "OTHER"), None);
        let mut implausible = route.clone();
        implausible["plausible"] = false.into();
        assert_eq!(route_for(&implausible, "EJU38WC"), None);
        assert_eq!(
            route_for(
                &serde_json::json!({"callsign":"EJU38WC", "_airports":[]}),
                "EJU38WC"
            ),
            None
        );
    }

    #[test]
    #[ignore = "requires network access to adsb.lol standing data"]
    fn resolves_eju38wc_from_live_standing_data() {
        let response: serde_json::Value = Client::builder()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap()
            .get("https://vrs-standing-data.adsb.lol/routes/EJ/EJU38WC.json")
            .send()
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .unwrap();
        let route = route_for(&response, "EJU38WC").expect("route available");
        assert!(!route.0.is_empty() && !route.1.is_empty());
    }

    #[test]
    fn handles_pause_across_midnight_and_boundaries() {
        let start = parse_clock("23:00").unwrap();
        let end = parse_clock("07:00").unwrap();
        assert!(!paused_at(22 * 60 + 59, start, end));
        assert!(paused_at(23 * 60, start, end));
        assert!(paused_at(0, start, end));
        assert!(!paused_at(7 * 60, start, end));
        assert!(!paused_at(12 * 60, start, start));
        assert_eq!(parse_clock("24:00"), None);
    }
}
