/* settings.rs
 *
 * Copyright 2026 furios
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with this program.  If not, see <https://www.gnu.org/licenses/>.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Typed access to the application's GSettings.
//!
//! Replaces the hand-rolled `~/.local/share/loci/map_profile` file and adds
//! the keys needed for the map position, units and (later) search history.

use gtk::gio;
use gtk::prelude::*;

use crate::sources::MapProfile;
use crate::util::Units;

const APP_ID: &str = "io.github.nico359.loci";

thread_local! {
    static SETTINGS: gio::Settings = gio::Settings::new(APP_ID);
}

fn with_settings<R>(f: impl FnOnce(&gio::Settings) -> R) -> R {
    SETTINGS.with(f)
}

/// The persisted map profile.
pub(crate) fn map_profile() -> MapProfile {
    with_settings(|s| MapProfile::from_setting(s.string("map-profile").as_str()))
}

pub(crate) fn set_map_profile(profile: MapProfile) {
    with_settings(|s| {
        let _ = s.set_string("map-profile", profile.setting_value());
    });
}

/// The last viewed map position as `(lat, lon)`, if one was ever stored.
pub(crate) fn last_position() -> Option<(f64, f64)> {
    let raw = with_settings(|s| s.string("last-location"));
    let (lat, lon) = raw.split_once(',')?;
    Some((lat.trim().parse().ok()?, lon.trim().parse().ok()?))
}

pub(crate) fn set_last_position(lat: f64, lon: f64) {
    with_settings(|s| {
        let _ = s.set_string("last-location", &format!("{lat},{lon}"));
    });
}

pub(crate) fn last_zoom() -> f64 {
    let zoom = with_settings(|s| s.double("last-zoom"));
    if (1.0..=20.0).contains(&zoom) {
        zoom
    } else {
        12.0
    }
}

pub(crate) fn set_last_zoom(zoom: f64) {
    with_settings(|s| {
        let _ = s.set_double("last-zoom", zoom);
    });
}

/// The units preference as stored: `"auto"`, `"metric"` or `"imperial"`.
pub(crate) fn units_preference() -> String {
    with_settings(|s| s.string("units").to_string())
}

pub(crate) fn set_units_preference(preference: &str) {
    with_settings(|s| {
        let _ = s.set_string("units", preference);
    });
}

/// The resolved distance units, applying the locale when the preference is
/// `"auto"`.
pub(crate) fn units() -> Units {
    match units_preference().as_str() {
        "metric" => Units::Metric,
        "imperial" => Units::Imperial,
        _ => locale_units(),
    }
}

/// Units implied by the locale. Only a few countries still use imperial /
/// US customary units for road distances.
fn locale_units() -> Units {
    static AUTO_UNITS: std::sync::OnceLock<Units> = std::sync::OnceLock::new();
    *AUTO_UNITS.get_or_init(|| {
        const IMPERIAL_COUNTRIES: [&str; 3] = ["US", "LR", "MM"];
        for name in gtk::glib::language_names() {
            if let Some(country) = name.split('_').nth(1) {
                if IMPERIAL_COUNTRIES.contains(&country.to_ascii_uppercase().as_str()) {
                    return Units::Imperial;
                }
            }
        }
        Units::Metric
    })
}
