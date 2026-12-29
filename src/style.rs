/* style.rs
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

//! The vector map style handed to libshumate.
//!
//! Built as a JSON string from the tile and glyph URLs of the active map
//! source, so the same style serves both the online (OpenFreeMap) and offline
//! (OSM Scout Server) profiles.

const STYLE_TEMPLATE: &str = include_str!("map-style.json");

fn escape_json_string_inner(value: &str) -> String {
    let quoted = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    quoted
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or("")
        .to_owned()
}

/// Builds the complete Mapbox GL style JSON using the given tile and glyph URLs.
pub(crate) fn build_style_json(tile_url: &str, glyph_url: &str) -> String {
    let tile = escape_json_string_inner(tile_url);
    let glyph = escape_json_string_inner(glyph_url);
    STYLE_TEMPLATE
        .replace("__TILE_URL__", &tile)
        .replace("__GLYPH_URL__", &glyph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_json_substitutes_urls_and_stays_valid_json() {
        let tile = "https://example.com/{z}/{x}/{y}.pbf?a=1&b=2";
        let glyph = "https://example.com/fonts/{fontstack}/{range}.pbf";
        let style = build_style_json(tile, glyph);
        let parsed: serde_json::Value = serde_json::from_str(&style).unwrap();
        assert_eq!(parsed["sources"]["openmaptiles"]["tiles"][0], tile);
        assert_eq!(parsed["glyphs"], glyph);
        assert!(parsed["layers"].as_array().is_some_and(|l| !l.is_empty()));
    }
}
