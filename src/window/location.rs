/* window/location.rs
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
use shumate::prelude::*;

use crate::util::haversine;

use super::LociWindow;

impl LociWindow {
    pub(super) fn setup_location(&self) {
        let imp = self.imp();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<
            crate::location::LocationFix,
        >();
        let (cmd_tx, cmd_rx) =
            tokio::sync::mpsc::unbounded_channel::<crate::location::LocationCommand>();
        *imp.location_commands.borrow_mut() = Some(cmd_tx);

        // The shared network/location runtime manages the portal session for
        // the lifetime of the window; commands start and pause the stream.
        crate::net::spawn(async move {
            crate::location::run_location_service(tx, cmd_rx).await;
        });

        // Consume fixes as they arrive; no polling timer is needed.
        let window_weak = self.downgrade();
        glib::spawn_future_local(async move {
            while let Some((lat, lon, heading, speed)) = rx.recv().await {
                let Some(window) = window_weak.upgrade() else {
                    break;
                };
                window.on_location_fix(lat, lon, heading, speed);
            }
        });

        // Only keep the GPS stream running while the window is focused (so a
        // fix is already warm when the user opens the map) or while active
        // navigation needs fixes even in the background.
        self.connect_is_active_notify(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| window.update_location_streaming()
        ));
        self.update_location_streaming();

        // Location button: re-centres the map on the latest known fix. The
        // portal session itself is managed by update_location_streaming().
        imp.location_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                let Some(window) = window_weak.upgrade() else { return; };
                let imp = window.imp();
                let loc = imp.current_location.borrow().clone();
                if let Some((lat, lon)) = loc {
                    if let Some(viewport) = imp.map.viewport() {
                        if imp.nav_controller.borrow().is_some() {
                            // Re-lock the navigation camera and reset the zoom.
                            imp.following.set(true);
                            let zoom = imp.nav_zoom_target.get().unwrap_or(16.0);
                            viewport.set_zoom_level(zoom);
                            imp.last_set_zoom.set(Some(zoom));
                        } else {
                            viewport.set_zoom_level(15.0);
                            imp.last_set_zoom.set(None);
                        }
                        viewport.set_location(lat, lon);
                        imp.last_set_location.set(Some((lat, lon)));
                    }
                }
            }
        });

    }

    /// Start or pause the portal location session according to whether it is
    /// currently needed: active window (keeps GPS warm for fast first fixes)
    /// or active navigation (must keep tracking in the background).
    pub(super) fn update_location_streaming(&self) {
        let should_stream = self.is_active() || self.imp().nav_controller.borrow().is_some();
        let imp = self.imp();
        if should_stream == imp.location_streaming.get() {
            return;
        }
        let Some(cmd_tx) = imp.location_commands.borrow().as_ref().cloned() else {
            return;
        };
        let command = if should_stream {
            crate::location::LocationCommand::Start
        } else {
            crate::location::LocationCommand::Pause
        };
        if cmd_tx.send(command).is_ok() {
            imp.location_streaming.set(should_stream);
        }
    }

    /// Handle one location fix from the single app-wide stream.
    pub(super) fn on_location_fix(
        &self,
        lat: f64,
        lon: f64,
        heading: Option<f64>,
        speed: Option<f64>,
    ) {
        let imp = self.imp();

        // Store fix so routing and the location button can use it
        *imp.current_location.borrow_mut() = Some((lat, lon));

        // Pan to the first fix automatically; subsequent pans only on button press
        if !imp.first_fix_received.get() {
            imp.first_fix_received.set(true);
            if let Some(viewport) = imp.map.viewport() {
                viewport.set_zoom_level(15.0);
                viewport.set_location(lat, lon);
            }
        }

        // A route preview may have been opened before the first fix arrived;
        // enable Start as soon as both GPS and a route are available.
        if imp.route_preview_revealer.reveals_child()
            && imp.pending_route.borrow().is_some()
            && !imp.route_start_button.is_sensitive()
        {
            imp.route_start_button.set_sensitive(true);
            imp.route_start_button
                .set_tooltip_text(Some(&gettext("Start Navigation")));
        }

        if imp.nav_controller.borrow().is_some() {
            self.handle_navigation_fix(lat, lon, heading, speed);
        } else {
            self.animate_location_marker(lat, lon);
        }
    }

    /// Animate the location dot between fixes on the normal map view. The
    /// render timer only lives for the duration of the animation, so a
    /// stationary or backgrounded map never wakes up needlessly.
    pub(super) fn animate_location_marker(&self, lat: f64, lon: f64) {
        let imp = self.imp();
        if imp.last_dot_pos.borrow().is_none() {
            if let Some(marker) = imp.location_marker.borrow().as_ref() {
                marker.set_location(lat, lon);
            }
            *imp.last_dot_pos.borrow_mut() = Some((lat, lon));
            return;
        }
        let moved = imp
            .last_dot_pos
            .borrow()
            .is_some_and(|(lat0, lon0)| haversine(lat0, lon0, lat, lon) > 0.05);
        if !moved {
            return;
        }
        super::navigation::start_marker_animation(imp, (lat, lon));
        self.install_render_timer();
    }

}
