/* util.rs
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

//! Small, dependency-free helpers: geodesic maths and human-readable formatting.

use gettextrs::gettext;

/// Haversine distance in metres between two WGS-84 coordinates.
pub(crate) fn haversine(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const R: f64 = 6_371_000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    2.0 * R * a.sqrt().asin()
}

/// Great-circle bearing from point 1 → point 2, in clockwise degrees from north [0, 360).
pub(crate) fn compute_bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let lat1r = lat1.to_radians();
    let lat2r = lat2.to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * lat2r.cos();
    let x = lat1r.cos() * lat2r.sin() - lat1r.sin() * lat2r.cos() * dlon.cos();
    let bearing = y.atan2(x).to_degrees();
    (bearing + 360.0) % 360.0
}

/// Capitalises the first letter of `s`, replacing underscores with spaces.
pub(crate) fn capitalize(s: &str) -> String {
    let spaced = s.replace('_', " ");
    let mut chars = spaced.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().to_string() + chars.as_str(),
    }
}

/// Distance units used when formatting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Units {
    #[default]
    Metric,
    Imperial,
}

/// Ramer-Douglas-Peucker simplification in a local metric plane. Keeps the
/// endpoints and any point further than `tolerance_m` from the simplified line.
pub(crate) fn simplify_polyline(points: &[(f64, f64)], tolerance_m: f64) -> Vec<(f64, f64)> {
    if points.len() <= 2 || tolerance_m <= 0.0 {
        return points.to_vec();
    }

    let lat0 = points[0].0;
    let lon0 = points[0].1;
    let m_per_deg_lat = 111_320.0;
    let m_per_deg_lon = (111_320.0 * lat0.to_radians().cos()).max(1.0);
    let xy: Vec<(f64, f64)> = points
        .iter()
        .map(|&(lat, lon)| ((lon - lon0) * m_per_deg_lon, (lat - lat0) * m_per_deg_lat))
        .collect();

    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    let tol2 = tolerance_m * tolerance_m;

    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let (ax, ay) = xy[start];
        let (bx, by) = xy[end];
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;

        let mut max_dist2 = -1.0;
        let mut max_index = start;
        for (i, &(px, py)) in xy.iter().enumerate().take(end).skip(start + 1) {
            let dist2 = if len2 > 0.0 {
                let t = (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0);
                let qx = ax + dx * t;
                let qy = ay + dy * t;
                (px - qx).powi(2) + (py - qy).powi(2)
            } else {
                (px - ax).powi(2) + (py - ay).powi(2)
            };
            if dist2 > max_dist2 {
                max_dist2 = dist2;
                max_index = i;
            }
        }

        if max_dist2 > tol2 {
            keep[max_index] = true;
            stack.push((start, max_index));
            stack.push((max_index, end));
        }
    }

    points
        .iter()
        .zip(keep)
        .filter_map(|(point, kept)| kept.then_some(*point))
        .collect()
}

/// Formats a distance in metres according to `units`.
pub(crate) fn format_distance(meters: f64, units: Units) -> String {
    match units {
        Units::Metric => {
            if meters >= 1000.0 {
                format!("{:.1} {}", meters / 1000.0, gettext("km"))
            } else {
                format!("{} {}", meters.round() as u32, gettext("m"))
            }
        }
        Units::Imperial => {
            // Show feet below 1000 ft and miles above, as navigation UIs do.
            let feet = meters * 3.280_839_895;
            if feet < 1000.0 {
                format!("{} {}", feet.round() as u32, gettext("ft"))
            } else {
                format!("{:.1} {}", meters / 1609.344, gettext("mi"))
            }
        }
    }
}

/// Formats a duration in seconds as minutes, or hours and minutes.
pub(crate) fn format_duration(seconds: f64) -> String {
    let total = seconds.round() as u64;
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    if hours > 0 {
        format!("{} {} {} {}", hours, gettext("h"), mins, gettext("min"))
    } else if mins == 0 {
        gettext("< 1 min")
    } else {
        format!("{} {}", mins, gettext("min"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haversine_one_degree_of_latitude() {
        // 1° of latitude is ~111.19 km on a sphere of radius 6371 km.
        let d = haversine(0.0, 0.0, 1.0, 0.0);
        assert!((d - 111_194.9).abs() < 1.0, "got {d}");
    }

    #[test]
    fn haversine_is_symmetric_and_zero_for_same_point() {
        assert_eq!(haversine(52.5, 13.4, 52.5, 13.4), 0.0);
        let a = haversine(52.52, 13.405, 48.13, 11.57);
        let b = haversine(48.13, 11.57, 52.52, 13.405);
        assert!((a - b).abs() < 1e-6, "not symmetric: {a} vs {b}");
    }

    #[test]
    fn bearing_to_cardinal_directions() {
        assert!(compute_bearing(0.0, 0.0, 1.0, 0.0).abs() < 1e-6); // north
        assert!((compute_bearing(0.0, 0.0, 0.0, 1.0) - 90.0).abs() < 1e-6); // east
    }

    #[test]
    fn distance_formatting() {
        assert_eq!(format_distance(0.4, Units::Metric), "0 m");
        assert_eq!(format_distance(500.0, Units::Metric), "500 m");
        assert_eq!(format_distance(1499.0, Units::Metric), "1.5 km");
        assert_eq!(format_distance(100.0, Units::Imperial), "328 ft");
        assert_eq!(format_distance(1609.344, Units::Imperial), "1.0 mi");
    }

    #[test]
    fn duration_formatting() {
        assert_eq!(format_duration(30.0), "< 1 min");
        assert_eq!(format_duration(90.0), "1 min");
        assert_eq!(format_duration(3661.0), "1 h 1 min");
    }

    #[test]
    fn capitalize_replaces_underscores() {
        assert_eq!(capitalize("restaurant"), "Restaurant");
        assert_eq!(capitalize("fast_food"), "Fast food");
        assert_eq!(capitalize(""), "");
    }
    #[test]
    fn simplify_polyline_drops_collinear_points() {
        let line = [(0.0, 0.0), (0.0001, 0.0), (0.0002, 0.0), (0.0003, 0.0)];
        let out = simplify_polyline(&line, 2.0);
        assert_eq!(out, vec![(0.0, 0.0), (0.0003, 0.0)]);
    }

    #[test]
    fn simplify_polyline_keeps_significant_bend() {
        let line = [(0.0, 0.0), (0.0005, 0.0005), (0.001, 0.0)];
        let out = simplify_polyline(&line, 2.0);
        assert_eq!(out, line.to_vec());
    }
}
