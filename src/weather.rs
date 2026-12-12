//! Weather from Open-Meteo (free, no key): the current reading, the next
//! 12 hours and 3 days for a place, fetched with `curl` and cached in
//! `$XDG_CACHE_HOME/rn/weather.json`, so the window shows it without waiting
//! on the network. DESIGN.md, Weather.

use crate::config::Weather as Config;
use serde::{Deserialize, Serialize};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How often the home forecast is fetched again.
pub const REFRESH: Duration = Duration::from_secs(15 * 60);
/// A reading older than this says how old it is.
const STALE: i64 = 60 * 60;
const HOURS: usize = 12;
const FETCH_SECONDS: &str = "15";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Place {
    /// "Novi Sad, Serbia".
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    /// The name it was looked up by, so the config's is looked up once.
    #[serde(default)]
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Now {
    pub temp: f64,
    pub feels: f64,
    pub humidity: f64,
    pub wind: f64,
    pub code: u8,
    pub day: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hour {
    /// "14:00", the place's own time.
    pub time: String,
    pub temp: f64,
    pub code: u8,
    pub day: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// "2026-12-13".
    pub date: String,
    pub min: f64,
    pub max: f64,
    pub code: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Forecast {
    pub place: Place,
    pub imperial: bool,
    /// Unix seconds.
    pub fetched: i64,
    pub now: Now,
    pub hours: Vec<Hour>,
    pub days: Vec<Day>,
}

impl Forecast {
    pub fn temp_unit(&self) -> &'static str {
        if self.imperial { "°F" } else { "°C" }
    }

    pub fn wind_unit(&self) -> &'static str {
        if self.imperial { "mph" } else { "km/h" }
    }

    /// "21 °C, partly cloudy, feels 19 °C", and its age when old.
    pub fn summary(&self, now: i64) -> String {
        let unit = self.temp_unit();
        let mut text = format!(
            "{} {unit}, {}, feels {} {unit}",
            round(self.now.temp),
            describe(self.now.code).to_lowercase(),
            round(self.now.feels)
        );
        if now - self.fetched > STALE {
            text.push_str(&format!(
                ", {} ago",
                crate::clipboard::age_short(now - self.fetched)
            ));
        }
        text
    }
}

/// A temperature as shown: whole degrees, never "-0".
pub fn round(value: f64) -> i64 {
    let rounded = value.round() as i64;
    if rounded == 0 { 0 } else { rounded }
}

/// The WMO weather code in words.
pub fn describe(code: u8) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mainly clear",
        2 => "Partly cloudy",
        3 => "Overcast",
        45 | 48 => "Fog",
        51 | 53 | 55 => "Drizzle",
        56 | 57 => "Freezing drizzle",
        61 => "Light rain",
        63 => "Rain",
        65 => "Heavy rain",
        66 | 67 => "Freezing rain",
        71 => "Light snow",
        73 => "Snow",
        75 => "Heavy snow",
        77 => "Snow grains",
        80..=82 => "Rain showers",
        85 | 86 => "Snow showers",
        95 => "Thunderstorm",
        96 | 99 => "Thunderstorm with hail",
        _ => "Unknown",
    }
}

/// The icon theme's standard name for the WMO weather code.
pub fn icon(code: u8, day: bool) -> String {
    let (name, night) = match code {
        0 | 1 => ("weather-clear", true),
        2 => ("weather-few-clouds", true),
        3 => ("weather-overcast", false),
        45 | 48 => ("weather-fog", false),
        51 | 53 | 61 | 80 => ("weather-showers-scattered", false),
        55..=67 | 81 | 82 => ("weather-showers", false),
        71..=77 | 85 | 86 => ("weather-snow", false),
        95..=99 => ("weather-storm", false),
        _ => ("weather-severe-alert", false),
    };
    if night && !day {
        format!("{name}-night")
    } else {
        name.into()
    }
}

/// "Mon" for "2026-12-14".
pub fn weekday(date: &str) -> &'static str {
    let mut parts = date.splitn(3, '-').map(|p| p.parse::<i64>().unwrap_or(1));
    let (y, m, d) = (
        parts.next().unwrap_or(1970),
        parts.next().unwrap_or(1),
        parts.next().unwrap_or(1),
    );
    // Sakamoto's method: 0 is Sunday.
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    let i = (y + y / 4 - y / 100 + y / 400 + T[((m - 1).clamp(0, 11)) as usize] + d).rem_euclid(7);
    ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][i as usize]
}

fn get(url: &str) -> Result<String, String> {
    let out = Command::new("curl")
        .args(["-fsS", "--max-time", FETCH_SECONDS, url])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(error.trim().trim_start_matches("curl: ").to_string());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// Up to `count` places named `name`, best first.
pub fn geocode(name: &str, count: usize) -> Result<Vec<Place>, String> {
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={}&count={count}&language=en&format=json",
        crate::web::encode(name.trim())
    );
    parse_places(&get(&url)?, name)
}

pub fn parse_places(json: &str, query: &str) -> Result<Vec<Place>, String> {
    #[derive(Deserialize)]
    struct Found {
        #[serde(default)]
        results: Vec<Result_>,
    }
    #[derive(Deserialize)]
    struct Result_ {
        name: String,
        latitude: f64,
        longitude: f64,
        #[serde(default)]
        country: String,
    }
    let found: Found = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(found
        .results
        .into_iter()
        .map(|r| Place {
            name: if r.country.is_empty() {
                r.name
            } else {
                format!("{}, {}", r.name, r.country)
            },
            lat: r.latitude,
            lon: r.longitude,
            query: query.trim().into(),
        })
        .collect())
}

/// The forecast for `place`, fetched now.
pub fn fetch(place: &Place, imperial: bool, now: i64) -> Result<Forecast, String> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=temperature_2m,apparent_temperature,relative_humidity_2m,weather_code,is_day,wind_speed_10m\
         &hourly=temperature_2m,weather_code,is_day\
         &daily=weather_code,temperature_2m_max,temperature_2m_min\
         &timezone=auto&forecast_days=3{}",
        place.lat,
        place.lon,
        if imperial {
            "&temperature_unit=fahrenheit&wind_speed_unit=mph"
        } else {
            ""
        }
    );
    parse_forecast(&get(&url)?, place.clone(), imperial, now)
}

pub fn parse_forecast(
    json: &str,
    place: Place,
    imperial: bool,
    fetched: i64,
) -> Result<Forecast, String> {
    #[derive(Deserialize)]
    struct Raw {
        current: Current,
        hourly: Hourly,
        daily: Daily,
    }
    #[derive(Deserialize)]
    struct Current {
        time: String,
        temperature_2m: f64,
        apparent_temperature: f64,
        relative_humidity_2m: f64,
        weather_code: u8,
        is_day: u8,
        wind_speed_10m: f64,
    }
    #[derive(Deserialize)]
    struct Hourly {
        time: Vec<String>,
        temperature_2m: Vec<Option<f64>>,
        weather_code: Vec<Option<u8>>,
        is_day: Vec<Option<u8>>,
    }
    #[derive(Deserialize)]
    struct Daily {
        time: Vec<String>,
        weather_code: Vec<Option<u8>>,
        temperature_2m_max: Vec<Option<f64>>,
        temperature_2m_min: Vec<Option<f64>>,
    }
    let raw: Raw = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let c = raw.current;
    // From the current hour: "2026-12-12T09:30" is in "…T09:00".
    let hour = format!("{}:00", c.time.get(..13).unwrap_or(&c.time));
    let h = raw.hourly;
    let first = h
        .time
        .iter()
        .position(|t| *t >= hour)
        .unwrap_or(h.time.len());
    let hours = (first..h.time.len())
        .filter_map(|i| {
            Some(Hour {
                time: h.time[i].get(11..16)?.into(),
                temp: (*h.temperature_2m.get(i)?)?,
                code: h.weather_code.get(i).copied().flatten().unwrap_or(255),
                day: h.is_day.get(i).copied().flatten() != Some(0),
            })
        })
        .take(HOURS)
        .collect();
    let d = raw.daily;
    let days = (0..d.time.len())
        .filter_map(|i| {
            Some(Day {
                date: d.time[i].clone(),
                min: (*d.temperature_2m_min.get(i)?)?,
                max: (*d.temperature_2m_max.get(i)?)?,
                code: d.weather_code.get(i).copied().flatten().unwrap_or(255),
            })
        })
        .collect();
    Ok(Forecast {
        place,
        imperial,
        fetched,
        now: Now {
            temp: c.temperature_2m,
            feels: c.apparent_temperature,
            humidity: c.relative_humidity_2m,
            wind: c.wind_speed_10m,
            code: c.weather_code,
            day: c.is_day != 0,
        },
        hours,
        days,
    })
}

fn cache_path() -> std::path::PathBuf {
    crate::dirs::cache().join("weather.json")
}

fn places_path() -> std::path::PathBuf {
    crate::dirs::cache().join("weather-places.json")
}

/// The home forecast fetched last, however old.
pub fn cached() -> Option<Forecast> {
    serde_json::from_str(&std::fs::read_to_string(cache_path()).ok()?).ok()
}

/// The forecasts for `[weather] places` fetched last, however old.
pub fn cached_places() -> Vec<Forecast> {
    std::fs::read_to_string(places_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(value: &impl Serialize, path: std::path::PathBuf) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_string(value)?)?;
    std::fs::rename(tmp, path)
}

/// Home: the first of `[weather] places`; `None` when there are none.
pub fn home(config: &Config, cached: Option<&Forecast>) -> Option<Result<Place, String>> {
    let spec = config.places.first()?.trim();
    Some(resolve(spec, cached.filter(|f| f.place.query == spec)))
}

/// `"43.94, 18.79"` as latitude and longitude; `None` for a name.
pub fn coordinates(spec: &str) -> Option<(f64, f64)> {
    let (lat, lon) = spec.split_once(',')?;
    let (lat, lon) = (
        lat.trim().parse::<f64>().ok()?,
        lon.trim().parse::<f64>().ok()?,
    );
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then_some((lat, lon))
}

/// Where the place `spec` of `[weather] places` is: its coordinates, or its
/// name looked up, once: `cached`, the forecast fetched for it before,
/// keeps the answer.
fn resolve(spec: &str, cached: Option<&Forecast>) -> Result<Place, String> {
    let spec = spec.trim();
    if let Some((lat, lon)) = coordinates(spec) {
        return Ok(Place {
            name: format!("{lat:.2}, {lon:.2}"),
            lat,
            lon,
            query: spec.into(),
        });
    }
    if spec.is_empty() {
        return Err("a place with no name".into());
    }
    match cached {
        Some(f) => Ok(f.place.clone()),
        None => lookup(spec),
    }
}

/// The first place named `query`.
fn lookup(query: &str) -> Result<Place, String> {
    geocode(query, 1)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("no place named {query}"))
}

/// Fetches the forecast for each of `[weather] places` after home, each
/// looked up once, and caches them; a place that fails keeps the forecast
/// it had. What failed comes second.
pub fn refresh_places(config: &Config, now: i64) -> (Vec<Forecast>, Vec<String>) {
    let cached = cached_places();
    let imperial = config.units == "imperial";
    let (mut found, mut failed) = (Vec::new(), Vec::new());
    for spec in config.places.iter().skip(1).map(|s| s.trim()) {
        let old = cached.iter().find(|f| f.place.query == spec);
        match resolve(spec, old).and_then(|place| fetch(&place, imperial, now)) {
            Ok(forecast) => found.push(forecast),
            Err(error) => {
                failed.push(format!("{spec}: {error}"));
                found.extend(old.cloned());
            }
        }
    }
    if let Err(error) = save(&found, places_path()) {
        eprintln!("rn: {}: {error}", places_path().display());
    }
    (found, failed)
}

/// Fetches the home forecast and caches it; `None` when the config names
/// no place.
pub fn refresh_home(config: &Config, now: i64) -> Option<Result<Forecast, String>> {
    let cached = cached();
    let place = match home(config, cached.as_ref())? {
        Ok(place) => place,
        Err(error) => return Some(Err(error)),
    };
    let imperial = config.units == "imperial";
    Some(fetch(&place, imperial, now).inspect(|forecast| {
        if let Err(error) = save(forecast, cache_path()) {
            eprintln!("rn: {}: {error}", cache_path().display());
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORECAST: &str = r#"{"latitude":52.5,"current":{"time":"2026-12-12T22:30","interval":900,
        "temperature_2m":-0.4,"apparent_temperature":-4.5,"relative_humidity_2m":87,
        "weather_code":1,"is_day":0,"wind_speed_10m":14.1},
        "hourly":{"time":["2026-12-12T21:00","2026-12-12T22:00","2026-12-12T23:00","2026-12-13T00:00"],
        "temperature_2m":[1.0,0.5,null,-1.2],"weather_code":[3,1,1,71],"is_day":[0,0,0,0]},
        "daily":{"time":["2026-12-12","2026-12-13"],"weather_code":[77,80],
        "temperature_2m_max":[3.3,1.7],"temperature_2m_min":[-0.2,-0.3]}}"#;

    fn place() -> Place {
        Place {
            name: "Berlin, Germany".into(),
            lat: 52.52,
            lon: 13.41,
            query: "Berlin".into(),
        }
    }

    #[test]
    fn a_forecast_starts_at_the_current_hour() {
        let f = parse_forecast(FORECAST, place(), false, 1000).unwrap();
        assert_eq!(f.now.code, 1);
        assert!(!f.now.day);
        let hours: Vec<_> = f.hours.iter().map(|h| (h.time.as_str(), h.temp)).collect();
        assert_eq!(
            hours,
            [("22:00", 0.5), ("00:00", -1.2)],
            "the null hour is left out"
        );
        assert_eq!(f.days.len(), 2);
        assert_eq!((f.days[1].min, f.days[1].max), (-0.3, 1.7));
        assert_eq!(f.summary(1000), "0 °C, mainly clear, feels -5 °C");
        assert_eq!(
            f.summary(1000 + 3 * 3600),
            "0 °C, mainly clear, feels -5 °C, 3h ago"
        );
    }

    #[test]
    fn places_read_with_their_country_and_none_found_is_empty() {
        let json = r#"{"results":[{"name":"Novi Sad","latitude":45.25,"longitude":19.84,"country":"Serbia"}]}"#;
        let found = parse_places(json, " Novi Sad ").unwrap();
        assert_eq!(found[0].name, "Novi Sad, Serbia");
        assert_eq!(found[0].query, "Novi Sad");
        assert!(
            parse_places(r#"{"generationtime_ms":0.06}"#, "x")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn codes_have_words_icons_and_night_icons() {
        assert_eq!(describe(2), "Partly cloudy");
        assert_eq!(icon(0, true), "weather-clear");
        assert_eq!(icon(0, false), "weather-clear-night");
        assert_eq!(icon(3, false), "weather-overcast");
        assert_eq!(icon(63, true), "weather-showers");
        assert_eq!(icon(73, true), "weather-snow");
        assert_eq!(weekday("2026-12-12"), "Sat");
        assert_eq!(weekday("2024-02-29"), "Thu");
    }

    #[test]
    fn home_is_the_first_place_by_coordinates_or_the_cached_lookup() {
        let mut config = Config::default();
        assert!(home(&config, None).is_none(), "no place set");
        config.places = vec!["45, 20.5".into(), "x".into()];
        let home_place = home(&config, None).unwrap().unwrap();
        assert_eq!(
            (home_place.name.as_str(), home_place.lon),
            ("45.00, 20.50", 20.5)
        );
        assert_eq!(coordinates("-33.87,151.21"), Some((-33.87, 151.21)));
        assert_eq!(coordinates("Paris, France"), None);
        assert_eq!(coordinates("95, 10"), None, "no latitude past the pole");
        config.places = vec![" Berlin ".into()];
        let cached = parse_forecast(FORECAST, place(), false, 0).unwrap();
        assert_eq!(cached.place.query, "Berlin", "looked up as Berlin");
        assert_eq!(home(&config, Some(&cached)).unwrap().unwrap(), place());
    }
}
