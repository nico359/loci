/* window/navigation.rs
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
use std::sync::Arc;

use crate::sources::TravelMode;
use crate::util::{compute_bearing, format_distance, format_duration, haversine};

use super::{imp, LociWindow};

/// A deviation detector that only checks the *current* route step (index 0 of remaining_steps).
///
/// Ferrostar's built-in `StaticThreshold` checks ALL remaining steps, so if you're within
/// `max_acceptable_deviation` metres of ANY future step (common on urban grids with parallel
/// streets), it reports `NoDeviation` even when you've clearly departed from the route.
/// By checking only the current step we avoid these false negatives.
struct CurrentStepDeviationDetector {
    max_acceptable_deviation: f64,
}

impl ferrostar::deviation_detection::RouteDeviationDetector for CurrentStepDeviationDetector {
    fn check_route_deviation(
        &self,
        _route: ferrostar::models::Route,
        trip_state: ferrostar::navigation_controller::models::TripState,
    ) -> ferrostar::deviation_detection::RouteDeviation {
        use ferrostar::deviation_detection::{DeviationKind, RouteDeviation};
        use ferrostar::navigation_controller::models::TripState;
        use geo::Point;

        if let TripState::Navigating { user_location, remaining_steps, .. } = trip_state {
            if let Some(step) = remaining_steps.first() {
                let point = Point::from(user_location);
                let line: geo::LineString = step.geometry.iter()
                    .map(|c| geo::coord! { x: c.lng, y: c.lat })
                    .collect();
                if let Some(dist) = ferrostar::algorithms::deviation_from_line(&point, &line) {
                    if dist > self.max_acceptable_deviation {
                        return RouteDeviation::Deviation {
                            kind: DeviationKind::CompletelyOffRoute { deviation_from_route_line: dist },
                        };
                    }
                }
            }
        }
        RouteDeviation::NoDeviation
    }
}


impl LociWindow {
    /// Start the Ferrostar NavigationController and begin streaming GPS updates.
    pub(super) fn start_navigation(&self, origin: (f64, f64), route: ferrostar::models::Route) {
        use ferrostar::navigation_controller::NavigationController;
        use ferrostar::navigation_controller::Navigator;
        use ferrostar::models::{GeographicCoordinate, UserLocation};

        let config = Self::nav_controller_config();

        // Store destination for rerouting (last point in route geometry)
        let destination = route.geometry.last().map(|c| (c.lat, c.lng)).unwrap_or(origin);
        let imp = self.imp();
        imp.navigation_gen.set(imp.navigation_gen.get() + 1);
        imp.nav_arriving.set(false);
        if let Some(old_task) = imp.reroute_task.borrow_mut().take() {
            old_task.abort();
        }
        *imp.nav_destination.borrow_mut() = Some(destination);
        imp.is_rerouting.set(false);
        *imp.last_reroute_at.borrow_mut() = None;
        *imp.reroute_result.lock().unwrap_or_else(|e| e.into_inner()) = None;

        let controller = Arc::new(NavigationController::new(route, config));
        glib::g_debug!("loci", "[nav] NavigationController created, calling get_initial_state...");

        let initial_location = UserLocation {
            coordinates: GeographicCoordinate { lat: origin.0, lng: origin.1 },
            horizontal_accuracy: 10.0,
            course_over_ground: None,
            timestamp: std::time::SystemTime::now(),
            speed: None,
        };
        // get_initial_state() returns a NavState already in TripState::Navigating
        let first_state = controller.get_initial_state(initial_location);

        *imp.nav_controller.borrow_mut() = Some(controller.clone());

        // Store first state
        {
            let mut state_lock = imp.nav_state.lock().unwrap_or_else(|e| e.into_inner());
            *state_lock = Some(first_state.clone());
        }

        // Show nav banner and populate with first instruction
        imp.nav_banner_revealer.set_reveal_child(true);
        imp.place_revealer.set_reveal_child(false);
        Self::update_nav_banner(imp, &first_state);

        // Centre map on current position immediately
        if let Some(viewport) = imp.map.viewport() {
            viewport.set_zoom_level(16.0);
            viewport.set_location(origin.0, origin.1);
        }

        // Follow the user until they pan away; the location button re-centres.
        imp.following.set(true);
        imp.last_set_location.set(None);
        imp.last_set_zoom.set(None);
        imp.nav_zoom_target.set(None);
        imp.last_nav_fix_time.set(None);
        *imp.last_nav_pos.borrow_mut() = None;
        imp.recent_positions.borrow_mut().clear();
        // Start the render timer for smooth dot movement and the follow camera.
        *imp.extrap_fix0.borrow_mut() = None;
        *imp.extrap_fix1.borrow_mut() = None;
        *imp.last_dot_pos.borrow_mut() = None;
        imp.route_geometry.borrow_mut().clear();
        self.install_render_timer();
        *imp.heading_from.borrow_mut() = None;
        *imp.heading_to.borrow_mut() = None;
        *imp.heading_anim_start.borrow_mut() = None;

        // Inhibit screen idle while navigating via GTK application inhibit API.
        if let Some(app) = self.application() {
            let cookie = app.inhibit(
                Some(self),
                gtk::ApplicationInhibitFlags::IDLE,
                Some(&gettext("Turn-by-turn navigation is active")),
            );
            *imp.idle_inhibit.borrow_mut() = Some(cookie);
        }

        // Navigation always needs location updates, even if the window is not
        // focused on screen.
        self.update_location_streaming();
    }

    /// Shared Ferrostar controller configuration, used for the initial route and
    /// every reroute.
    pub(super) fn nav_controller_config() -> ferrostar::navigation_controller::models::NavigationControllerConfig {
        use ferrostar::deviation_detection::RouteDeviationTracking;
        use ferrostar::navigation_controller::models::{
            CourseFiltering, NavigationControllerConfig, WaypointAdvanceMode,
        };
        use ferrostar::navigation_controller::step_advance::conditions::{
            DistanceEntryAndExitCondition, DistanceToEndOfStepCondition,
        };

        // Advance only after actually reaching and passing the maneuver, rather
        // than up to 25 m early. Premature advancement switches the current step
        // and makes the snapped position jump forward onto the next step's line
        // (very visible at sharp turns and roundabouts).
        NavigationControllerConfig {
            waypoint_advance: WaypointAdvanceMode::WaypointWithinRange(50.0),
            step_advance_condition: Arc::new(DistanceEntryAndExitCondition::default()),
            arrival_step_advance_condition: Arc::new(DistanceToEndOfStepCondition {
                distance: 10,
                minimum_horizontal_accuracy: 50,
            }),
            route_deviation_tracking: RouteDeviationTracking::Custom {
                detector: Arc::new(CurrentStepDeviationDetector {
                    max_acceptable_deviation: 30.0,
                }),
            },
            snapped_location_course_filtering: CourseFiltering::SnapToRoute,
        }
    }

    /// Process one raw GPS fix while navigating. Called directly from the single
    /// app-wide location stream, so there is no polling timer to keep alive or
    /// tear down.
    pub(super) fn handle_navigation_fix(
        &self,
        lat: f64,
        lon: f64,
        gps_heading: Option<f64>,
        gps_speed: Option<f64>,
    ) {
        use ferrostar::deviation_detection::RouteDeviation;
        use ferrostar::models::{CourseOverGround, GeographicCoordinate, UserLocation};
        use ferrostar::navigation_controller::models::TripState;
        use ferrostar::navigation_controller::{NavigationController, Navigator};

        let imp = self.imp();
        if imp.nav_arriving.get() {
            *imp.current_location.borrow_mut() = Some((lat, lon));
            return;
        }

        // Build course_over_ground from GPS heading, or compute from position delta
        // only when the device has moved enough to produce a meaningful bearing.
        // Tiny GPS jitter (~1-3m) between fixes produces garbage bearings, so we
        // require at least MIN_BEARING_DIST metres of movement before using the
        // computed fallback. If no reliable heading is available, pass None so
        // Ferrostar snaps position without spinning the map.
        const MIN_BEARING_DIST: f64 = 10.0; // metres

        // Speed for the navigation zoom: prefer the GPS-reported value,
        // otherwise derive it from the previous fix and its timestamp.
        let fix_time = std::time::Instant::now();
        let computed_speed = match (*imp.last_nav_pos.borrow(), imp.last_nav_fix_time.get()) {
            (Some((plat, plon)), Some(prev)) => {
                let dt = fix_time.duration_since(prev).as_secs_f64();
                (dt > 0.2).then(|| haversine(plat, plon, lat, lon) / dt)
            }
            _ => None,
        };
        imp.last_nav_fix_time.set(Some(fix_time));
        imp.nav_zoom_target.set(gps_speed.or(computed_speed).map(nav_zoom_for_speed));

        let course = gps_heading
            .map(|h| {
                glib::g_debug!("loci", "[nav] heading: GPS {h:.1}°");
                CourseOverGround::new(h, None)
            })
            .or_else(|| {
                let prev = *imp.last_nav_pos.borrow();
                prev.and_then(|(prev_lat, prev_lon)| {
                    let dist = haversine(prev_lat, prev_lon, lat, lon);
                    if dist >= MIN_BEARING_DIST {
                        let bearing = compute_bearing(prev_lat, prev_lon, lat, lon);
                        glib::g_debug!("loci", "[nav] heading: computed {bearing:.1}° ({dist:.0}m delta)");
                        Some(CourseOverGround::new(bearing, None))
                    } else {
                        glib::g_debug!("loci", "[nav] heading: none (delta {dist:.1}m < threshold)");
                        None
                    }
                })
            });

        let user_location = UserLocation {
            coordinates: GeographicCoordinate { lat, lng: lon },
            horizontal_accuracy: 10.0,
            course_over_ground: course,
            timestamp: std::time::SystemTime::now(),
            speed: None,
        };

        // If a reroute just completed, swap in the new controller and reset state.
        {
            let mut slot = imp.reroute_result.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(new_route) = slot.take() {
                drop(slot);
                let new_controller = Arc::new(NavigationController::new(
                    new_route.clone(),
                    Self::nav_controller_config(),
                ));
                let first_state = new_controller.get_initial_state(UserLocation {
                    coordinates: GeographicCoordinate { lat, lng: lon },
                    horizontal_accuracy: 10.0,
                    course_over_ground: course,
                    timestamp: std::time::SystemTime::now(),
                    speed: None,
                });
                if let Some(layer) = imp.route_layer.borrow().clone() {
                    layer.remove_all();
                    super::route::draw_route_geometry(&layer, &new_route.geometry);
                }
                *imp.nav_controller.borrow_mut() = Some(new_controller);
                *imp.nav_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(first_state.clone());
                imp.is_rerouting.set(false);
                Self::update_nav_banner(imp, &first_state);
                *imp.current_location.borrow_mut() = Some((lat, lon));
                *imp.last_nav_pos.borrow_mut() = Some((lat, lon));
                return;
            }
        }

        // Read current controller (may have been swapped by reroute)
        let Some(controller) = imp.nav_controller.borrow().clone() else {
            return;
        };

        // Update navigation state
        let new_state = {
            let mut state_lock = imp.nav_state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(old_state) = state_lock.take() else {
                return;
            };
            let updated = controller.update_user_location(user_location, old_state);
            *state_lock = Some(updated.clone());
            updated
        };

        // Update location state
        *imp.current_location.borrow_mut() = Some((lat, lon));
        *imp.last_nav_pos.borrow_mut() = Some((lat, lon));

        // Animate the dot to the snapped position only when on-route.
        // When off-route, Ferrostar still snaps to the nearest point on the old
        // route line, so the dot would hang there instead of following the user.
        let (dot_pos, route_heading) = if let TripState::Navigating {
            snapped_user_location,
            deviation,
            remaining_steps,
            ..
        } = new_state.trip_state()
        {
            match deviation {
                RouteDeviation::NoDeviation => {
                    let pos = (
                        snapped_user_location.coordinates.lat,
                        snapped_user_location.coordinates.lng,
                    );
                    // CourseFiltering::SnapToRoute gives us the route-tangent heading
                    // directly from Ferrostar — perfectly smooth, no GPS noise.
                    let heading = snapped_user_location
                        .course_over_ground
                        .map(|c| c.degrees as f64);
                    // Cache the remaining route so the render timer can move
                    // the dot along the road rather than cutting corners.
                    let mut geometry: Vec<(f64, f64)> = Vec::new();
                    for step in &remaining_steps {
                        for c in &step.geometry {
                            let point = (c.lat, c.lng);
                            if geometry.last() != Some(&point) {
                                geometry.push(point);
                            }
                        }
                    }
                    *imp.route_geometry.borrow_mut() = geometry;
                    (pos, heading)
                }
                RouteDeviation::Deviation { .. } => {
                    imp.route_geometry.borrow_mut().clear();
                    ((lat, lon), None)
                }
            }
        } else {
            imp.route_geometry.borrow_mut().clear();
            ((lat, lon), None)
        };
        push_extrap_fix(imp, dot_pos.0, dot_pos.1);

        // Direction of travel from raw positions. Off route there is no
        // route tangent, and the platform heading (compass/COG) can be
        // missing or unreliable, so this is the dependable source.
        let travel_heading = update_travel_heading(imp, lat, lon);

        // Map rotation heading.
        // On-route: route tangent from Ferrostar (zero noise, follows roads).
        // Off-route: travel bearing from recent positions, then platform heading.
        let map_heading = route_heading.or(travel_heading).or(gps_heading);
        if let Some(heading) = map_heading {
            let diff = imp
                .heading_to
                .borrow()
                .map(|cur| {
                    let d = (heading - cur).abs();
                    if d > 180.0 { 360.0 - d } else { d }
                })
                .unwrap_or(360.0);
            // 5° dead-zone: suppress GPS jitter without hiding real turns
            if diff >= 5.0 {
                set_heading_target(imp, heading);
            }
        }

        // Update banner from trip state
        if matches!(new_state.trip_state(), TripState::Complete { .. }) {
            imp.nav_arriving.set(true);
            imp.nav_instruction_label
                .set_text(&gettext("You have arrived!"));
            imp.nav_distance_label.set_text("");
            imp.nav_maneuver_icon
                .set_icon_name(Some("flag-filled-symbolic"));
            let nav_gen = imp.navigation_gen.get();
            glib::timeout_add_local_once(std::time::Duration::from_secs(3), {
                let window_weak = self.downgrade();
                move || {
                    if let Some(w) = window_weak.upgrade() {
                        // Only stop if the same navigation session is still active.
                        if w.imp().navigation_gen.get() == nav_gen
                            && w.imp().nav_controller.borrow().is_some()
                        {
                            w.stop_navigation();
                        }
                    }
                }
            });
            return;
        }
        Self::update_nav_banner(imp, &new_state);

        // Trigger reroute when off-route (10 s cooldown, one request at a time)
        if let TripState::Navigating {
            deviation: RouteDeviation::Deviation { .. },
            ..
        } = new_state.trip_state()
        {
            let now = std::time::Instant::now();
            let can_reroute = !imp.is_rerouting.get() && {
                let last = imp.last_reroute_at.borrow();
                last.map_or(true, |t| now.duration_since(t).as_secs() >= 10)
            };
            if can_reroute {
                *imp.last_reroute_at.borrow_mut() = Some(now);
                imp.is_rerouting.set(true);
                imp.nav_instruction_label.set_text(&gettext("Rerouting…"));
                imp.nav_distance_label.set_text("");
                if let Some(dest) = *imp.nav_destination.borrow() {
                    let from = (lat, lon);
                    let profile = imp.current_profile.get();
                    let map_profile = *imp.map_profile.borrow();
                    let window_weak = glib::SendWeakRef::from(self.downgrade());
                    let nav_gen = imp.navigation_gen.get();
                    if let Some(old_task) = imp.reroute_task.borrow_mut().take() {
                        old_task.abort();
                    }
                    let handle = crate::net::spawn(async move {
                        let route = crate::sources::route(map_profile, from, dest, profile).await;
                        if route.is_none() {
                            glib::g_warning!("loci", "[nav] reroute request failed");
                        }
                        glib::MainContext::default().invoke(move || {
                            let Some(w) = window_weak.into_weak_ref().upgrade() else {
                                return;
                            };
                            let imp = w.imp();
                            // Ignore results from a previous navigation session.
                            if imp.navigation_gen.get() != nav_gen {
                                return;
                            }
                            if let Some(route) = route {
                                *imp.reroute_result.lock().unwrap_or_else(|e| e.into_inner()) = Some(route);
                            } else {
                                // Clear the in-flight flag so a later fix can retry
                                // instead of being stuck in "Rerouting…" forever.
                                imp.is_rerouting.set(false);
                            }
                        });
                    });
                    *imp.reroute_task.borrow_mut() = Some(handle);
                }
            }
        }
    }

    pub(super) fn setup_navigation(&self) {
        let imp = self.imp();

        // Default profile
        imp.current_profile.set(TravelMode::Car);

        // Mode toggle buttons: form a radio group so only one can be active at a time.
        imp.route_mode_bike_button.set_group(Some(&*imp.route_mode_car_button));
        imp.route_mode_foot_button.set_group(Some(&*imp.route_mode_car_button));

        let connect_mode_button = |btn: &gtk::ToggleButton, profile: TravelMode| {
            btn.connect_toggled({
                let window_weak = self.downgrade();
                move |btn| {
                    if !btn.is_active() { return; }
                    let Some(window) = window_weak.upgrade() else { return };
                    let imp = window.imp();
                    imp.current_profile.set(profile);
                    // Re-fetch the preview if it is currently visible
                    let dest = *imp.preview_destination.borrow();
                    let origin = {
                        let pending = *imp.pending_origin.borrow();
                        let current = *imp.current_location.borrow();
                        pending.or(current)
                    };
                    if imp.route_preview_revealer.reveals_child() {
                        if let (Some(origin), Some(dest)) = (origin, dest) {
                            let name = imp.preview_dest_name.borrow().clone();
                            window.request_route_preview_from(origin, dest, name);
                        }
                    }
                }
            });
        };
        connect_mode_button(&imp.route_mode_car_button, TravelMode::Car);
        connect_mode_button(&imp.route_mode_bike_button, TravelMode::Bike);
        connect_mode_button(&imp.route_mode_foot_button, TravelMode::Foot);

        imp.nav_stop_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                if let Some(w) = window_weak.upgrade() {
                    w.stop_navigation();
                }
            }
        });
        imp.route_start_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                let Some(window) = window_weak.upgrade() else { return };
                let imp = window.imp();
                let route = imp.pending_route.borrow_mut().take();
                let origin = imp.pending_origin.borrow_mut().take();
                if let (Some(route), Some(origin)) = (route, origin) {
                    imp.route_preview_revealer.set_reveal_child(false);
                    window.start_navigation(origin, route);
                }
            }
        });
        imp.route_cancel_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                let Some(window) = window_weak.upgrade() else { return };
                let imp = window.imp();
                imp.route_preview_revealer.set_reveal_child(false);
                // Invalidate and abort any in-flight route request so it cannot
                // repopulate the preview after the user cancelled it.
                imp.route_request_gen.set(imp.route_request_gen.get() + 1);
                if let Some(old_task) = imp.route_task.borrow_mut().take() {
                    old_task.abort();
                }
                *imp.pending_route.borrow_mut() = None;
                *imp.pending_origin.borrow_mut() = None;
                *imp.preview_destination.borrow_mut() = None;
                // Clear drawn route
                let layer_opt = imp.route_layer.borrow().clone();
                if let Some(layer) = layer_opt { layer.remove_all(); }
                // Clear marker
                let marker_opt = imp.marker_layer.borrow().clone();
                if let Some(layer) = marker_opt { layer.remove_all(); }
            }
        });
    }

    pub(super) fn stop_navigation(&self) {
        let imp = self.imp();
        imp.navigation_gen.set(imp.navigation_gen.get() + 1);
        imp.nav_arriving.set(false);
        if let Some(old_task) = imp.reroute_task.borrow_mut().take() {
            old_task.abort();
        }
        if let Some(old_task) = imp.route_task.borrow_mut().take() {
            old_task.abort();
        }
        imp.nav_banner_revealer.set_reveal_child(false);
        imp.nav_remaining_distance_label.set_text("");
        imp.nav_remaining_time_label.set_text("");
        *imp.nav_controller.borrow_mut() = None;
        *imp.nav_state.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *imp.pending_route.borrow_mut() = None;
        *imp.pending_origin.borrow_mut() = None;
        *imp.last_nav_pos.borrow_mut() = None;
        imp.following.set(true);
        imp.last_set_location.set(None);
        imp.last_set_zoom.set(None);
        imp.nav_zoom_target.set(None);
        imp.last_nav_fix_time.set(None);
        imp.recent_positions.borrow_mut().clear();
        *imp.heading_from.borrow_mut() = None;
        *imp.heading_to.borrow_mut() = None;
        *imp.heading_anim_start.borrow_mut() = None;
        *imp.nav_destination.borrow_mut() = None;
        *imp.last_reroute_at.borrow_mut() = None;
        imp.is_rerouting.set(false);
        *imp.reroute_result.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.remove_render_timer();
        imp.route_geometry.borrow_mut().clear();
        *imp.extrap_fix0.borrow_mut() = None;
        *imp.extrap_fix1.borrow_mut() = None;
        *imp.anim_from.borrow_mut() = None;
        *imp.anim_to.borrow_mut() = None;
        *imp.anim_start.borrow_mut() = None;
        *imp.last_dot_pos.borrow_mut() = None;
        // Release screen idle inhibit
        if let Some(cookie) = imp.idle_inhibit.borrow_mut().take() {
            if let Some(app) = self.application() {
                app.uninhibit(cookie);
            }
        }
        if let Some(viewport) = imp.map.viewport() {
            viewport.set_rotation(0.0);
        }
        // Clear route layer and marker
        let layer_opt = imp.route_layer.borrow().clone();
        if let Some(layer) = layer_opt { layer.remove_all(); }
        if let Some(layer) = imp.marker_layer.borrow().as_ref() { layer.remove_all(); }

        // Navigation is over; pause the GPS stream again if the window is in
        // the background.
        self.update_location_streaming();
    }

    /// Update the nav banner labels/icon from a NavState.
    pub(super) fn update_nav_banner(imp: &imp::LociWindow, state: &ferrostar::navigation_controller::models::NavState) {
        use ferrostar::navigation_controller::models::TripState;
        glib::g_debug!("loci", "[nav] update_nav_banner called, trip_state variant check...");
        match state.trip_state() {
            TripState::Navigating { visual_instruction, remaining_steps, progress, .. } => {
                glib::g_debug!("loci", "[nav] TripState::Navigating — dist_to_maneuver={:.0}m", progress.distance_to_next_maneuver);
                let text = visual_instruction
                    .as_ref()
                    .map(|vi| vi.primary_content.text.clone())
                    // visual_instruction is None when we're far from the trigger distance.
                    // Show the next step's instruction as a lookahead ("Turn right onto Oak Ave").
                    // remaining_steps[0] is the current step; [1] is the upcoming one.
                    .or_else(|| remaining_steps.get(1).map(|s| s.instruction.clone()))
                    .or_else(|| remaining_steps.first().and_then(|s| s.road_name.clone()))
                    .unwrap_or_else(|| gettext("Continue"));
                // When the visual_instruction hasn't triggered yet, peek at the current step's
                // (not-yet-active) visual instruction to get the correct upcoming maneuver icon.
                let lookahead_vi = remaining_steps.first()
                    .and_then(|s| s.visual_instructions.first());
                let icon = maneuver_icon(
                    visual_instruction.as_ref()
                        .and_then(|vi| vi.primary_content.maneuver_type)
                        .or_else(|| lookahead_vi.and_then(|vi| vi.primary_content.maneuver_type)),
                    visual_instruction.as_ref()
                        .and_then(|vi| vi.primary_content.maneuver_modifier)
                        .or_else(|| lookahead_vi.and_then(|vi| vi.primary_content.maneuver_modifier)),
                );
                imp.nav_instruction_label.set_text(&text);
                let units = imp.units.get();
                imp.nav_distance_label.set_text(&format_distance(progress.distance_to_next_maneuver, units));
                imp.nav_maneuver_icon.set_icon_name(Some(icon));
                imp.nav_remaining_distance_label.set_text(&format_distance(progress.distance_remaining, units));
                imp.nav_remaining_time_label.set_text(&format_duration(progress.duration_remaining));
            }
            TripState::Complete { .. } => glib::g_debug!("loci", "[nav] TripState::Complete"),
            TripState::Idle { .. } => glib::g_debug!("loci", "[nav] TripState::Idle — nav controller did not advance"),
        }
    }

    /// Installs the navigation render timer. It extrapolates the dot
    /// between GPS fixes and drives the follow camera; it only runs while
    /// navigating, so an idle app does not wake it at all.
    pub(super) fn install_render_timer(&self) {
        let imp = self.imp();
        if imp.render_timer.borrow().is_some() {
            return;
        }
        // 30 fps is smooth enough for the dot/camera and substantially lighter
        // on phone CPUs/GPUs than a 60 fps timer.
        let id = glib::timeout_add_local(std::time::Duration::from_millis(33), {
            let window_weak = self.downgrade();
            move || {
                let Some(window) = window_weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let imp = window.imp();

                // Compute display position via linear extrapolation (CoMaps-style).
                // We project the dot forward from the last GPS fix using the velocity
                // between the two most-recent fixes, so it continuously advances rather
                // than waiting for the next fix.  Safety limits mirror CoMaps:
                //   • interval between fixes must be 50 ms–2.1 s
                //   • extrapolation window capped at 2 s
                //   • maximum extrapolation distance 100 m (prevents runaway on bad data)
                let fix0 = *imp.extrap_fix0.borrow();
                let fix1 = *imp.extrap_fix1.borrow();
                let navigating = imp.nav_controller.borrow().is_some();

                let mut extrapolated = false;
                let mut pos = if let Some((lat1, lon1, _)) = fix1 {
                    (lat1, lon1)
                } else {
                    imp.last_dot_pos.borrow().unwrap_or((f64::NAN, f64::NAN))
                };

                // Only extrapolate during active navigation; this state is
                // updated from navigation's snapped fixes.
                if navigating {
                    if let (Some((lat1, lon1, t1)), Some((lat0, lon0, t0))) = (fix1, fix0) {
                        let dt_between = (t1 - t0).as_secs_f64();
                        let dt_after = t1.elapsed().as_secs_f64();
                        if dt_between > 0.05 && dt_between < 2.1 && dt_after < 2.0 {
                            let speed = haversine(lat0, lon0, lat1, lon1) / dt_between;
                            if speed > 0.05 {
                                extrapolated = true;
                                let advance = (speed * dt_after).min(100.0);
                                // During navigation, follow the cached route geometry so
                                // the dot rounds corners instead of cutting across them.
                                let geometry = imp.route_geometry.borrow();
                                pos = if geometry.len() >= 2 {
                                    advance_along_polyline(&geometry, (lat1, lon1), advance)
                                } else {
                                    // No route geometry (off route): straight-line projection.
                                    let vel_lat = (lat1 - lat0) / dt_between;
                                    let vel_lon = (lon1 - lon0) / dt_between;
                                    let elat = lat1 + vel_lat * dt_after;
                                    let elon = lon1 + vel_lon * dt_after;
                                    if haversine(lat1, lon1, elat, elon) < 100.0 {
                                        (elat, elon)
                                    } else {
                                        (lat1, lon1)
                                    }
                                };
                            }
                        }
                    }
                }

                // Fallback: interpolate from the last displayed position toward
                // the newest fix. This also animates the dot outside navigation.
                if !extrapolated {
                    let anim_start = *imp.anim_start.borrow();
                    let anim_from = *imp.anim_from.borrow();
                    let anim_to = *imp.anim_to.borrow();
                    if let (Some(start), Some(from), Some(to)) = (anim_start, anim_from, anim_to) {
                        let t = (start.elapsed().as_secs_f64() / MARKER_ANIM_SECS).min(1.0);
                        pos = (
                            from.0 + (to.0 - from.0) * t,
                            from.1 + (to.1 - from.1) * t,
                        );
                        if t >= 1.0 {
                            *imp.anim_start.borrow_mut() = None;
                        }
                    }
                }

                if pos.0.is_nan() || pos.1.is_nan() {
                    if !navigating && imp.anim_start.borrow().is_none() {
                        *imp.render_timer.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    }
                    return glib::ControlFlow::Continue;
                }
                let (lat, lon) = pos;

                // Only touch the marker when the dot moved enough to matter.
                // When stationary the extrapolated position is unchanged and
                // setting it every frame forces needless map redraws.
                let dot_moved = imp
                    .last_dot_pos
                    .borrow()
                    .map_or(true, |(dlat, dlon)| haversine(dlat, dlon, lat, lon) > 0.05);
                if dot_moved {
                    if let Some(marker) = imp.location_marker.borrow().as_ref() {
                        marker.set_location(lat, lon);
                    }
                    *imp.last_dot_pos.borrow_mut() = Some((lat, lon));
                }

                // During navigation, keep the camera on the user unless they have
                // panned or zoomed away; the location button re-centres.
                if navigating {
                    if let Some(viewport) = imp.map.viewport() {
                        if imp.following.get() {
                            let moved = imp.last_set_location.get().is_some_and(|(llat, llon)| {
                                haversine(viewport.latitude(), viewport.longitude(), llat, llon) > 1.0
                            }) || imp.last_set_zoom.get().is_some_and(|lz| {
                                (viewport.zoom_level() - lz).abs() > 0.01
                            });
                            if moved {
                                imp.following.set(false);
                            }
                        }

                        if imp.following.get() {
                            let camera_moved = imp.last_set_location.get().map_or(true, |(llat, llon)| {
                                haversine(llat, llon, lat, lon) > 0.05
                            });
                            if camera_moved {
                                viewport.set_location(lat, lon);
                                imp.last_set_location.set(Some((lat, lon)));
                            }

                            // Ease the zoom towards the speed-derived target,
                            // stopping once we have converged.
                            if let Some(target) = imp.nav_zoom_target.get() {
                                let current = viewport.zoom_level();
                                let next = current + (target - current) * 0.12;
                                if (next - current).abs() > 0.0005 {
                                    viewport.set_zoom_level(next);
                                    imp.last_set_zoom.set(Some(next));
                                }
                            } else if imp.last_set_zoom.get() != Some(viewport.zoom_level()) {
                                imp.last_set_zoom.set(Some(viewport.zoom_level()));
                            }

                            let h_start = *imp.heading_anim_start.borrow();
                            let h_from  = *imp.heading_from.borrow();
                            let h_to    = *imp.heading_to.borrow();
                            if let (Some(hs), Some(hf), Some(ht)) = (h_start, h_from, h_to) {
                                let h_dur = imp.heading_anim_dur.get().max(0.05);
                                let t_linear = (hs.elapsed().as_secs_f64() / h_dur).min(1.0);
                                // Smoothstep ease-in-out: t²(3−2t) — feels natural for map rotation
                                let ht_val = t_linear * t_linear * (3.0 - 2.0 * t_linear);
                                // Interpolate shortest angular path
                                let mut delta = ht - hf;
                                if delta > 180.0 { delta -= 360.0; }
                                if delta < -180.0 { delta += 360.0; }
                                let heading = ((hf + delta * ht_val) + 360.0) % 360.0;
                                viewport.set_rotation(-heading.to_radians());
                                if t_linear >= 1.0 {
                                    // Animation finished; stop updating rotation
                                    // until a new heading target is set.
                                    *imp.heading_anim_start.borrow_mut() = None;
                                }
                            }
                        }
                    }
                }

                // Outside navigation the timer only needs to run while a marker
                // animation is in progress; stop it once the dot is settled.
                if !navigating && imp.anim_start.borrow().is_none() {
                    *imp.render_timer.borrow_mut() = None;
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            }
        });
        *imp.render_timer.borrow_mut() = Some(id);
    }

    /// Removes the navigation render timer, if one is installed.
    pub(super) fn remove_render_timer(&self) {
        if let Some(id) = self.imp().render_timer.borrow_mut().take() {
            id.remove();
        }
    }

}

/// Track recent raw positions and return a stable direction of travel once the
/// user has moved far enough. Used for map rotation when off route, where there
/// is no route tangent and the platform heading may be missing or unreliable.
fn update_travel_heading(imp: &imp::LociWindow, lat: f64, lon: f64) -> Option<f64> {
    const MIN_BASELINE_M: f64 = 15.0;
    const MAX_AGE_S: f64 = 8.0;

    let now = std::time::Instant::now();
    let mut history = imp.recent_positions.borrow_mut();
    history.push((lat, lon, now));

    // Keep the history time-bounded so it cannot grow without limit.
    while history
        .first()
        .is_some_and(|(_, _, t)| now.duration_since(*t).as_secs_f64() > MAX_AGE_S)
    {
        history.remove(0);
    }

    // Prefer the oldest point that is far enough away to give a stable bearing;
    // this avoids the jitter of a bearing taken between two nearby fixes.
    history
        .iter()
        .find(|(plat, plon, _)| haversine(*plat, *plon, lat, lon) >= MIN_BASELINE_M)
        .map(|(plat, plon, _)| compute_bearing(*plat, *plon, lat, lon))
}

/// Advance `distance` metres along `polyline`, starting from the point on the
/// polyline nearest to `from`. Works in a local metric plane, which is accurate
/// over the short spans used for position extrapolation.
fn advance_along_polyline(polyline: &[(f64, f64)], from: (f64, f64), distance: f64) -> (f64, f64) {
    if polyline.len() < 2 || distance <= 0.0 {
        return from;
    }

    let (lat0, lon0) = from;
    let m_per_deg_lat = 111_320.0;
    let m_per_deg_lon = (111_320.0 * lat0.to_radians().cos()).max(1.0);
    let to_xy = |p: (f64, f64)| ((p.1 - lon0) * m_per_deg_lon, (p.0 - lat0) * m_per_deg_lat);
    let to_ll = |x: f64, y: f64| (lat0 + y / m_per_deg_lat, lon0 + x / m_per_deg_lon);

    // Project inline in the local plane instead of allocating a converted copy
    // of the whole route on every animation frame.
    // Nearest segment to `from`, which is the origin in this local plane.
    let mut best: Option<(f64, usize, f64)> = None;
    let mut prev = to_xy(polyline[0]);
    for i in 0..polyline.len() - 1 {
        let next = to_xy(polyline[i + 1]);
        let (ax, ay) = prev;
        let (bx, by) = next;
        let (dx, dy) = (bx - ax, by - ay);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            ((-ax * dx) + (-ay * dy)) / len2
        } else {
            0.0
        }
        .clamp(0.0, 1.0);
        let (px, py) = (ax + dx * t, ay + dy * t);
        let dist2 = px * px + py * py;
        if best.map_or(true, |(bd, _, _)| dist2 < bd) {
            best = Some((dist2, i, t));
        }
        prev = next;
    }
    let Some((_, seg, t)) = best else {
        return from;
    };

    let seg_len = {
        let a = to_xy(polyline[seg]);
        let b = to_xy(polyline[seg + 1]);
        (b.0 - a.0).hypot(b.1 - a.1)
    };

    // Walk forward from the projected point by `distance`.
    let mut remaining = distance + t * seg_len;
    let mut i = seg;
    while i < polyline.len() - 1 {
        let (ax, ay) = to_xy(polyline[i]);
        let (bx, by) = to_xy(polyline[i + 1]);
        let len = (bx - ax).hypot(by - ay);
        if remaining <= len || i == polyline.len() - 2 {
            let frac = if len > 0.0 { (remaining / len).clamp(0.0, 1.0) } else { 0.0 };
            return to_ll(ax + (bx - ax) * frac, ay + (by - ay) * frac);
        }
        remaining -= len;
        i += 1;
    }
    polyline.last().copied().unwrap_or(from)
}

/// Target zoom for navigation: slower travel zooms in, faster travel zooms out.
/// Roughly 17 when stopped, easing down to 15 at highway speed.
fn nav_zoom_for_speed(meters_per_second: f64) -> f64 {
    let kmh = (meters_per_second * 3.6).max(0.0);
    (17.0 - kmh / 45.0).clamp(15.0, 17.0)
}

/// Maps a ferrostar maneuver type/modifier to the bundled symbolic icon name.
fn maneuver_icon(
    maneuver_type: Option<ferrostar::models::ManeuverType>,
    maneuver_modifier: Option<ferrostar::models::ManeuverModifier>,
) -> &'static str {
    use ferrostar::models::{ManeuverModifier as Mod, ManeuverType as Typ};
    match (maneuver_type, maneuver_modifier) {
        (Some(Typ::Arrive), _) => "flag-filled-symbolic",
        (Some(Typ::Depart), _) => "find-location-symbolic",
        (Some(Typ::Roundabout) | Some(Typ::Rotary) | Some(Typ::ExitRoundabout) | Some(Typ::ExitRotary), _) => "maps-direction-roundabout-symbolic",
        (_, Some(Mod::SharpLeft)) => "maps-direction-sharpleft-symbolic",
        (_, Some(Mod::SharpRight)) => "maps-direction-sharpright-symbolic",
        (_, Some(Mod::Left)) => "maps-direction-left-symbolic",
        (_, Some(Mod::Right)) => "maps-direction-right-symbolic",
        (_, Some(Mod::SlightLeft)) => "maps-direction-slightleft-symbolic",
        (_, Some(Mod::SlightRight)) => "maps-direction-slightright-symbolic",
        (_, Some(Mod::UTurn)) => "maps-direction-u-turn-right-symbolic",
        _ => "maps-direction-continue-symbolic",
    }
}

/// Attach a Photon geocoding autocomplete popover to any `GtkEntry`-like widget.
///
/// `on_select` is called on the main thread when the user taps a result row.
/// It receives a clone of the selected `PhotonFeature`.

/// Duration of the fallback marker interpolation between two fixes. A new fix
/// restarts the animation from the currently displayed position, so movement
/// stays continuous even if fixes are irregular.
const MARKER_ANIM_SECS: f64 = 1.0;

/// Start an animation of the marker from its currently displayed position to
/// `to`. Used as a fallback when velocity extrapolation is not usable and for
/// non-navigation location updates.
pub(super) fn start_marker_animation(imp: &imp::LociWindow, to: (f64, f64)) {
    let from = imp.last_dot_pos.borrow().unwrap_or(to);
    if haversine(from.0, from.1, to.0, to.1) <= 0.05 {
        return;
    }
    *imp.anim_from.borrow_mut() = Some(from);
    *imp.anim_to.borrow_mut() = Some(to);
    *imp.anim_start.borrow_mut() = Some(std::time::Instant::now());
}

/// Push a new GPS fix into the two-slot linear-extrapolation buffer.
/// fix0 ← old fix1, fix1 ← (lat, lon, now).
fn push_extrap_fix(imp: &imp::LociWindow, lat: f64, lon: f64) {
    let now = std::time::Instant::now();
    let prev = *imp.extrap_fix1.borrow();
    *imp.extrap_fix0.borrow_mut() = prev;
    *imp.extrap_fix1.borrow_mut() = Some((lat, lon, now));
    // Keep a fallback interpolation target in case extrapolation is invalid
    // for this pair of fixes (or the dot is off route).
    let from = imp.last_dot_pos.borrow().unwrap_or((lat, lon));
    *imp.anim_from.borrow_mut() = Some(from);
    *imp.anim_to.borrow_mut() = Some((lat, lon));
    *imp.anim_start.borrow_mut() = Some(now);
}

/// Set a new heading animation target (degrees clockwise from north).
/// Duration = |delta_deg| / 60  → 60°/s rotation speed (90° takes 1.5 s).
/// Interpolation uses a smoothstep ease-in-out curve so turns accelerate
/// and decelerate naturally rather than spinning at constant speed.
fn set_heading_target(imp: &imp::LociWindow, heading: f64) {
    let dur = imp.heading_anim_dur.get().max(0.05);
    let current = {
        let hs = *imp.heading_anim_start.borrow();
        let hf = *imp.heading_from.borrow();
        let ht = *imp.heading_to.borrow();
        match (hs, hf, ht) {
            (Some(s), Some(f), Some(t)) => {
                let tval = (s.elapsed().as_secs_f64() / dur).min(1.0);
                let mut delta = t - f;
                if delta > 180.0 { delta -= 360.0; }
                if delta < -180.0 { delta += 360.0; }
                ((f + delta * tval) + 360.0) % 360.0
            }
            (_, _, Some(t)) => t,
            _ => heading,
        }
    };
    // Duration = delta_deg / 60  → ~60°/s rotation speed.
    // A 90° turn takes 1.5 s, a 10° correction takes 0.17 s.
    // Clamped to [0.15 s, 1.5 s] so small corrections finish quickly and
    // large U-turns don't spin forever.
    let mut delta = heading - current;
    if delta > 180.0  { delta -= 360.0; }
    if delta < -180.0 { delta += 360.0; }
    let new_dur = (delta.abs() / 60.0).clamp(0.15, 1.5);
    imp.heading_anim_dur.set(new_dur);
    *imp.heading_from.borrow_mut()       = Some(current);
    *imp.heading_to.borrow_mut()         = Some(heading);
    *imp.heading_anim_start.borrow_mut() = Some(std::time::Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_along_straight_polyline() {
        let line = [(0.0, 0.0), (0.001, 0.0)];
        let (lat, lon) = advance_along_polyline(&line, (0.0, 0.0), 50.0);
        assert!((lat - 50.0 / 111_320.0).abs() < 1e-6);
        assert!(lon.abs() < 1e-9);
    }

    #[test]
    fn advance_follows_corner_not_chord() {
        let line = [(0.0, 0.0), (0.001, 0.0), (0.001, 0.001)];
        let (lat, lon) = advance_along_polyline(&line, (0.001, 0.0), 100.0);
        assert!((lat - 0.001).abs() < 1e-6);
        assert!(lon > 0.0008);
    }

    #[test]
    fn zoom_decreases_with_speed_and_stays_bounded() {
        assert_eq!(nav_zoom_for_speed(0.0), 17.0);
        assert!(nav_zoom_for_speed(10.0) < 17.0);
        assert_eq!(nav_zoom_for_speed(100.0), 15.0);
    }
}
