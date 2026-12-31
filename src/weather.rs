//! Optional temperature and humidity for the clock, from open-meteo.com (no key needed).
//! Only the city name typed into the settings is sent.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use serde::Deserialize;

use crate::config::Settings;

#[derive(Deserialize)]
struct Places {
    #[serde(default)]
    results: Vec<Place>,
}

#[derive(Deserialize)]
struct Place {
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize)]
struct Forecast {
    current: Current,
}

#[derive(Deserialize)]
struct Current {
    temperature_2m: f32,
    relative_humidity_2m: f32,
}

fn fetch(agent: &ureq::Agent, city: &str, fahrenheit: bool) -> Result<String> {
    let places: Places = agent
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query("name", city)
        .query("count", "1")
        .call()?
        .body_mut()
        .read_json()?;
    let place = places.results.first().context("city not found")?;
    let f: Forecast = agent
        .get("https://api.open-meteo.com/v1/forecast")
        .query("latitude", place.latitude.to_string())
        .query("longitude", place.longitude.to_string())
        .query("current", "temperature_2m,relative_humidity_2m")
        .query("temperature_unit", if fahrenheit { "fahrenheit" } else { "celsius" })
        .call()?
        .body_mut()
        .read_json()?;
    Ok(format!(
        "{:.1} °{} · {:.0} %",
        f.current.temperature_2m,
        if fahrenheit { 'F' } else { 'C' },
        f.current.relative_humidity_2m
    ))
}

/// Background thread keeping the text line up to date (every 15 minutes).
pub fn spawn(settings: Arc<Mutex<Settings>>) -> Arc<Mutex<Option<String>>> {
    let out = Arc::new(Mutex::new(None));
    let shared = out.clone();
    std::thread::spawn(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().into();
        let (mut asked, mut next) = ((String::new(), false), Instant::now());
        loop {
            let wanted = {
                let s = settings.lock().unwrap();
                (s.weather_city.trim().to_string(), s.fahrenheit)
            };
            if wanted != asked {
                asked = wanted;
                next = Instant::now();
                *shared.lock().unwrap() = None;
            }
            if !asked.0.is_empty() && Instant::now() >= next {
                match fetch(&agent, &asked.0, asked.1) {
                    Ok(line) => {
                        *shared.lock().unwrap() = Some(line);
                        next = Instant::now() + Duration::from_secs(900);
                    }
                    Err(e) => {
                        log::warn!("Weather: {e:#}");
                        next = Instant::now() + Duration::from_secs(60);
                    }
                }
            }
            // Also debounces typing in the settings field.
            std::thread::sleep(Duration::from_secs(3));
        }
    });
    out
}
