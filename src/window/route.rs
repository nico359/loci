/* window/route.rs
 *
 * Copyright 2026 furios
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use gtk::prelude::*;
use gettextrs::gettext;
use adw::subclass::prelude::*;
use gtk::glib;

use crate::util::{format_distance, format_duration, simplify_polyline};

use super::{imp, LociWindow};

/// Add a simplified route polyline to the map layer. Simplification keeps
/// node counts (and redraw cost) reasonable for long routes.
pub(super) fn draw_route_geometry(
    layer: &shumate::PathLayer,
    geometry: &[ferrostar::models::GeographicCoordinate],
) {
    let points: Vec<(f64, f64)> = geometry.iter().map(|c| (c.lat, c.lng)).collect();
    for (lat, lon) in simplify_polyline(&points, 4.0) {
        layer.add_node(&shumate::Coordinate::new_full(lat, lon));
    }
}

impl LociWindow {
    pub(super) fn update_route_preview_labels(imp: &imp::LociWindow) {
        let units = imp.units.get();
        imp.route_distance_label
            .set_text(&format_distance(imp.preview_total_distance.get(), units));
        imp.route_time_label
            .set_text(&format_duration(imp.preview_total_duration.get()));
    }

    /// Fetch a route to `destination` using current GPS location as origin.
    pub(super) fn request_route_preview(&self, destination: (f64, f64), dest_name: String) {
        let imp = self.imp();
        let origin = match *imp.current_location.borrow() {
            Some(loc) => loc,
            None => {
                glib::g_debug!("loci", "No location fix yet — press the location button first");
                return;
            }
        };
        self.request_route_preview_from(origin, destination, dest_name);
    }

    /// Fetch a route from `origin` to `destination`, draw it, and show the route preview panel.
    /// Works without GPS — origin can be any geocoded coordinate.
    pub(super) fn request_route_preview_from(&self, origin: (f64, f64), destination: (f64, f64), dest_name: String) {
        let imp = self.imp();

        // Cache for mode-switch re-fetches
        *imp.preview_destination.borrow_mut() = Some(destination);
        *imp.preview_dest_name.borrow_mut() = dest_name.clone();
        *imp.pending_origin.borrow_mut() = Some(origin);
        // Drop any previous route: Start must stay disabled until this request
        // succeeds, otherwise it could launch the old route.
        *imp.pending_route.borrow_mut() = None;

        // Show destination name and loading state immediately
        imp.route_dest_label.set_text(&dest_name);
        imp.route_distance_label.set_text("…");
        imp.route_time_label.set_text("");
        imp.route_start_button.set_sensitive(false);

        imp.route_preview_revealer.set_reveal_child(true);

        // Invalidate any older in-flight routing request and remember this one.
        let gen = imp.route_request_gen.get() + 1;
        imp.route_request_gen.set(gen);
        if let Some(old_task) = imp.route_task.borrow_mut().take() {
            old_task.abort();
        }

        let profile = imp.current_profile.get();
        let map_profile = *imp.map_profile.borrow();
        let window_weak = glib::SendWeakRef::from(self.downgrade());

        let handle = crate::net::spawn(async move {
            let route = crate::sources::route(map_profile, origin, destination, profile).await;
            glib::MainContext::default().invoke(move || {
                let Some(window) = window_weak.into_weak_ref().upgrade() else {
                    return;
                };
                let imp = window.imp();
                // Drop results superseded by a newer request or a cancel.
                if imp.route_request_gen.get() != gen {
                    return;
                }

                let Some(route) = route else {
                    glib::g_warning!("loci", "Routing request failed");
                    imp.route_distance_label.set_text("—");
                    imp.route_time_label.set_text("—");
                    // Remove any previous route line so the preview does not
                    // keep showing a route that no longer matches the labels.
                    if let Some(layer) = imp.route_layer.borrow().clone() {
                        layer.remove_all();
                    }
                    window.show_toast(&gettext("Could not find a route"));
                    return;
                };

                // Draw the route geometry
                let layer_opt = imp.route_layer.borrow().clone();
                if let Some(layer) = layer_opt {
                    layer.remove_all();
                    draw_route_geometry(&layer, &route.geometry);
                }

                // Compute totals from steps
                let total_distance: f64 = route.steps.iter().map(|s| s.distance).sum();
                let total_duration: f64 = route.steps.iter().map(|s| s.duration).sum();

                imp.preview_total_distance.set(total_distance);
                imp.preview_total_duration.set(total_duration);
                Self::update_route_preview_labels(imp);

                // Store for "Start" button
                *imp.pending_route.borrow_mut() = Some(route);
                *imp.pending_origin.borrow_mut() = Some(origin);

                // GPS may have arrived while the route was being fetched.
                let has_gps = imp.current_location.borrow().is_some();
                imp.route_start_button.set_sensitive(has_gps);
                imp.route_start_button.set_tooltip_text(Some(
                    &if has_gps {
                        gettext("Start Navigation")
                    } else {
                        gettext("GPS required for navigation")
                    },
                ));
            });
        });
        *imp.route_task.borrow_mut() = Some(handle);
    }

}
