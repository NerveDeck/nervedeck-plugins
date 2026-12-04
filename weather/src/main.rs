//! Weather: current conditions and air quality for any place, from Open-Meteo (free, no account or
//! API key).

use plugin_kit::{Act, Error, Plugin, Result, Show, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(600);

fn get(url: &str, query: &[(&str, &str)]) -> Result<Value> {
    let mut req = ureq::get(url).timeout(Duration::from_secs(10));
    for (k, v) in query {
        req = req.query(k, v);
    }
    req.call().map_err(|e| Error::msg(format!("Weather service unavailable ({e})")))?.into_json().map_err(|e| Error::msg(format!("Weather service sent an invalid reply: {e}")))
}

#[derive(Clone)]
struct Place {
    lat: f64,
    lon: f64,
    name: String,
}

static PLACES: Mutex<Option<HashMap<String, Place>>> = Mutex::new(None);

/// "Pune", "Pune, India" or "18.52, 73.86" → coordinates (city lookups are cached).
fn place(text: &str) -> Result<Place> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::msg("Enter a location"));
    }
    if let Some((a, b)) = text.split_once(',') {
        if let (Ok(lat), Ok(lon)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>()) {
            return Ok(Place { lat, lon, name: format!("{lat:.2}, {lon:.2}") });
        }
    }
    if let Some(p) = PLACES.lock().unwrap().as_ref().and_then(|m| m.get(text)).cloned() {
        return Ok(p);
    }
    // "City, Country": search the city, prefer a result in that country or region.
    let (city, hint) = text.split_once(',').map_or((text, ""), |(c, h)| (c.trim(), h.trim()));
    let found = get("https://geocoding-api.open-meteo.com/v1/search", &[("name", city), ("count", "10")])?;
    let results = found["results"].as_array().cloned().unwrap_or_default();
    let matches = |r: &Value| ["country", "country_code", "admin1"].iter().any(|k| r[*k].as_str().is_some_and(|v| v.eq_ignore_ascii_case(hint)));
    let r = results.iter().find(|r| !hint.is_empty() && matches(r)).or(results.first()).ok_or_else(|| Error::msg(format!("No place called \"{text}\"")))?;
    let p = Place { lat: r["latitude"].as_f64().unwrap_or(0.0), lon: r["longitude"].as_f64().unwrap_or(0.0), name: r["name"].as_str().unwrap_or(city).to_string() };
    PLACES.lock().unwrap().get_or_insert_with(HashMap::new).insert(text.to_string(), p.clone());
    Ok(p)
}

/// Forecast replies are shared by every key for the same place and units for 10 minutes.
static FORECASTS: Mutex<Option<HashMap<String, (Instant, Value)>>> = Mutex::new(None);

fn forecast(p: &Place, fahrenheit: bool) -> Result<Value> {
    let key = format!("{:.3},{:.3},{fahrenheit}", p.lat, p.lon);
    if let Some((at, v)) = FORECASTS.lock().unwrap().as_ref().and_then(|m| m.get(&key)).cloned() {
        if at.elapsed() < REFRESH {
            return Ok(v);
        }
    }
    let (lat, lon) = (p.lat.to_string(), p.lon.to_string());
    let v = get(
        "https://api.open-meteo.com/v1/forecast",
        &[
            ("latitude", &lat),
            ("longitude", &lon),
            ("current", "temperature_2m,apparent_temperature,weather_code,is_day,relative_humidity_2m,wind_speed_10m"),
            ("daily", "weather_code,temperature_2m_max,temperature_2m_min,precipitation_probability_max"),
            ("hourly", "temperature_2m,weather_code,is_day"),
            ("forecast_hours", "24"),
            ("forecast_days", "7"),
            ("timezone", "auto"),
            ("temperature_unit", if fahrenheit { "fahrenheit" } else { "celsius" }),
        ],
    )?;
    FORECASTS.lock().unwrap().get_or_insert_with(HashMap::new).insert(key, (Instant::now(), v.clone()));
    Ok(v)
}

/// WMO weather code → (words, Lucide icon).
fn condition(code: i64, day: bool) -> (&'static str, &'static str) {
    match code {
        0 => ("Clear", if day { "sun" } else { "moon" }),
        1 | 2 => ("Partly cloudy", if day { "cloud-sun" } else { "cloud-moon" }),
        3 => ("Cloudy", "cloud"),
        45 | 48 => ("Fog", "cloud-fog"),
        51..=57 => ("Drizzle", "cloud-drizzle"),
        61..=67 | 80..=82 => ("Rain", "cloud-rain"),
        71..=77 | 85 | 86 => ("Snow", "cloud-snow"),
        95..=99 => ("Thunderstorm", "cloud-lightning"),
        _ => ("—", "cloud"),
    }
}

fn deg(v: &Value) -> String {
    v.as_f64().map_or("—".into(), |t| format!("{t:.0}°"))
}

/// US AQI or European AQI → its band's name.
fn aqi_band(v: i64, us: bool) -> &'static str {
    let bands: &[(i64, &str)] = if us {
        &[(50, "Good"), (100, "Moderate"), (150, "Unhealthy for some"), (200, "Unhealthy"), (300, "Very unhealthy"), (i64::MAX, "Hazardous")]
    } else {
        &[(20, "Good"), (40, "Fair"), (60, "Moderate"), (80, "Poor"), (100, "Very poor"), (i64::MAX, "Extremely poor")]
    };
    bands.iter().find(|(top, _)| v <= *top).map_or("", |(_, n)| n)
}

/// Show a problem (unknown place, no network) on the key itself instead of only in the log.
fn on_key(r: Result<Show>) -> Result<Show> {
    Ok(r.unwrap_or_else(|e| key(nervedeck_sdk::fit(e.message(), 12), "cloud-off")))
}

fn key(title: impl Into<String>, icon: &str) -> Show {
    Show { image: Some(format!("icons/keys/{icon}")), ..Show::title(title) }
}

fn read(inputs: &Value) -> Result<(Place, Value)> {
    let p = place(inputs["location"].as_str().unwrap_or(""))?;
    let f = forecast(&p, inputs["units"] == "f")?;
    Ok((p, f))
}

fn weather() -> Act {
    Act::default()
        // Pressing shows today's high/low and feels-like; the next refresh puts the current weather back.
        .answer(|s| {
            let (_, f) = read(s)?;
            let d = &f["daily"];
            Ok(Show::title(format!("H {} L {}\nfeels {}", deg(&d["temperature_2m_max"][0]), deg(&d["temperature_2m_min"][0]), deg(&f["current"]["apparent_temperature"]))))
        })
        .show(REFRESH, |s| {
            on_key(read(s).map(|(p, f)| {
                let c = &f["current"];
                let (words, icon) = condition(c["weather_code"].as_i64().unwrap_or(-1), c["is_day"] == 1);
                key(format!("{} {}\n{words}", nervedeck_sdk::fit(&p.name, 8), deg(&c["temperature_2m"])), icon)
            }))
        })
}

fn air_quality() -> Act {
    Act::default().show(Duration::from_secs(1800), |s| {
        let us = s["scale"] != "eu";
        let field = if us { "us_aqi" } else { "european_aqi" };
        let url = "https://air-quality-api.open-meteo.com/v1/air-quality";
        on_key(
            place(s["location"].as_str().unwrap_or(""))
                .and_then(|p| get(url, &[("latitude", &p.lat.to_string()), ("longitude", &p.lon.to_string()), ("current", field)]))
                .map(|v| match v["current"][field].as_i64() {
                    Some(a) => Show::title(format!("AQI {a}\n{}", aqi_band(a, us))),
                    None => Show::title("AQI n/a"),
                }),
        )
    })
}

fn main() -> Result {
    Plugin::new("com.nervedeck.weather", include_str!("../defaults.json")).action("weather", weather()).action("air-quality", air_quality()).run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_and_conditions() {
        assert_eq!(aqi_band(42, true), "Good");
        assert_eq!(aqi_band(89, true), "Moderate");
        assert_eq!(aqi_band(51, false), "Moderate");
        assert_eq!(condition(0, false), ("Clear", "moon"));
        assert_eq!(condition(63, true).0, "Rain");
    }

    #[test]
    fn coordinates_need_no_lookup() {
        let p = place(" 18.52 , 73.86 ").unwrap();
        assert_eq!((p.lat, p.lon), (18.52, 73.86));
        assert!(place("").is_err());
    }
}
