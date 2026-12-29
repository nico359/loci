/* window/mod.rs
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

use gtk::prelude::*;
use adw::subclass::prelude::*;
use gtk::{gio, glib};
use std::cell::RefCell;

use crate::geocoding::PhotonFeature;
use crate::settings;
use crate::sources::{MapProfile, TravelMode};
use crate::util::Units;

mod location;
mod map;
mod navigation;
mod route;
mod search;

mod imp {
    use super::*;

    #[derive(Default, gtk::CompositeTemplate)]
    #[template(resource = "/io/github/nico359/loci/window.ui")]
    pub struct LociWindow {
        #[template_child]
        pub toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub map: TemplateChild<shumate::SimpleMap>,
        #[template_child]
        pub search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub location_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub nav_banner_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub nav_instruction_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub nav_distance_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub nav_maneuver_icon: TemplateChild<gtk::Image>,
        #[template_child]
        pub nav_stop_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub nav_remaining_distance_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub nav_remaining_time_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub zoom_in_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub zoom_out_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub route_preview_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub route_dest_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub route_distance_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub route_time_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub route_start_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub route_cancel_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub route_mode_car_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub route_mode_bike_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub route_mode_foot_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub directions_button: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub planner_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub planner_close_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub planner_from_entry: TemplateChild<gtk::Entry>,
        #[template_child]
        pub planner_to_entry: TemplateChild<gtk::Entry>,
        #[template_child]
        pub planner_go_button: TemplateChild<gtk::Button>,

        // Place info panel (shown when a map symbol is tapped)
        #[template_child]
        pub place_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub place_name_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub place_subtitle_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub place_navigate_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub place_close_button: TemplateChild<gtk::Button>,

        pub marker_layer: RefCell<Option<shumate::MarkerLayer>>,
        pub location_layer: RefCell<Option<shumate::MarkerLayer>>,
        pub route_layer: RefCell<Option<shumate::PathLayer>>,
        pub current_location: RefCell<Option<(f64, f64)>>,
        pub current_results: RefCell<Vec<PhotonFeature>>,

        // Planner state: geocoded coords for from/to entries
        pub planner_from_coords: RefCell<Option<(f64, f64)>>,
        pub planner_to_coords: RefCell<Option<(f64, f64)>>,
        pub planner_to_name: RefCell<String>,

        // Pending route: stored after fetch, before user taps "Start"
        pub pending_route: RefCell<Option<ferrostar::models::Route>>,
        pub pending_origin: RefCell<Option<(f64, f64)>>,

        // Currently selected routing profile ("car", "bike", "foot")
        pub current_profile: std::cell::Cell<TravelMode>,
        // Cached preview destination for re-fetching when mode changes
        pub preview_destination: RefCell<Option<(f64, f64)>>,
        pub preview_dest_name: RefCell<String>,

        // Navigation state shared between the GPS thread and the main loop timer
        pub nav_controller: RefCell<Option<std::sync::Arc<ferrostar::navigation_controller::NavigationController>>>,
        pub nav_state: std::sync::Arc<std::sync::Mutex<Option<ferrostar::navigation_controller::models::NavState>>>,
        // Last known position used to compute bearing when GPS heading is unavailable
        pub last_nav_pos: RefCell<Option<(f64, f64)>>,
        // Navigation camera state: whether the map follows the user, plus the
        // last viewport values we set (used to detect a manual pan or zoom).
        pub following: std::cell::Cell<bool>,
        pub last_set_location: std::cell::Cell<Option<(f64, f64)>>,
        pub last_set_zoom: std::cell::Cell<Option<f64>>,
        // Zoom derived from the current speed, eased towards while following.
        pub nav_zoom_target: std::cell::Cell<Option<f64>>,
        // Timestamp of the previous navigation fix, for a speed fallback.
        pub last_nav_fix_time: std::cell::Cell<Option<std::time::Instant>>,
        // The navigation render timer, installed only while navigating.
        pub render_timer: RefCell<Option<glib::SourceId>>,
        // Remaining route geometry, cached so the render timer can project the
        // dot along the road instead of in a straight line.
        pub route_geometry: RefCell<Vec<(f64, f64)>>,
        // Last position written to the location marker; lets the render timer
        // avoid forcing a redraw when the dot has not meaningfully moved.
        pub last_dot_pos: RefCell<Option<(f64, f64)>>,
        // Whether the first GPS fix has already auto-centred the map.
        pub first_fix_received: std::cell::Cell<bool>,
        // Set while the "arrived" banner is on screen, so repeated fixes do not
        // reschedule the stop timer.
        pub nav_arriving: std::cell::Cell<bool>,
        // Monotonic generation counters used to discard stale async results.
        pub navigation_gen: std::cell::Cell<u64>,
        pub route_request_gen: std::cell::Cell<u64>,
        pub map_source_gen: std::cell::Cell<u64>,
        // Recent raw positions with timestamps, used to derive a stable travel
        // heading when off route (where there is no route tangent to use).
        pub recent_positions: RefCell<Vec<(f64, f64, std::time::Instant)>>,
        // Screen idle inhibit — held during navigation, dropped to release
        pub idle_inhibit: RefCell<Option<u32>>,

        // Persistent location dot and animation state for smooth inter-fix movement
        pub location_marker: RefCell<Option<shumate::Marker>>,
        pub anim_from: RefCell<Option<(f64, f64)>>,
        pub anim_to: RefCell<Option<(f64, f64)>>,
        pub anim_start: RefCell<Option<std::time::Instant>>,
        // Linear extrapolation buffer: two most-recent GPS fixes with receipt timestamps.
        // The render timer projects the dot forward beyond the latest fix using the velocity
        // vector between these two samples (CoMaps-style), eliminating the ~1 s display lag.
        pub extrap_fix0: RefCell<Option<(f64, f64, std::time::Instant)>>,
        pub extrap_fix1: RefCell<Option<(f64, f64, std::time::Instant)>>,
        // Heading animation (degrees) for smooth map rotation during navigation
        pub heading_from: RefCell<Option<f64>>,
        pub heading_to: RefCell<Option<f64>>,
        pub heading_anim_start: RefCell<Option<std::time::Instant>>,
        // Duration (seconds) for the current heading animation, computed proportionally
        // to the angular delta so small corrections finish quickly (CoMaps-style).
        pub heading_anim_dur: std::cell::Cell<f64>,

        // Rerouting — destination stored so we can re-request a route when off-route
        pub nav_destination: RefCell<Option<(f64, f64)>>,
        pub last_reroute_at: RefCell<Option<std::time::Instant>>,
        pub is_rerouting: std::cell::Cell<bool>,
        pub reroute_result: std::sync::Arc<std::sync::Mutex<Option<ferrostar::models::Route>>>,

        // Last tapped place from a symbol-clicked event
        pub tapped_place_coords: RefCell<Option<(f64, f64)>>,
        pub tapped_place_name: RefCell<String>,

        // Active backend set: online services or the offline Scout Server.
        pub map_profile: RefCell<MapProfile>,
        // Distance units, refreshed from settings at startup and on change
        pub units: std::cell::Cell<Units>,
        // Totals of the route currently shown in the preview panel, kept so the
        // labels can be reformatted when the units change.
        pub preview_total_distance: std::cell::Cell<f64>,
        pub preview_total_duration: std::cell::Cell<f64>,
        // Whether overlay layers have been added to the map (done once after first renderer)
        pub map_initialized: std::cell::Cell<bool>,
        // Controls the background location service: commands and whether the
        // portal session is currently meant to be streaming.
        pub location_commands: RefCell<Option<tokio::sync::mpsc::UnboundedSender<crate::location::LocationCommand>>>,
        pub location_streaming: std::cell::Cell<bool>,
        // Abortable network tasks, cancelled when superseded or stopped.
        pub route_task: RefCell<Option<tokio::task::JoinHandle<()>>>,
        pub reroute_task: RefCell<Option<tokio::task::JoinHandle<()>>>,
        pub map_source_task: RefCell<Option<tokio::task::JoinHandle<()>>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for LociWindow {
        const NAME: &'static str = "LociWindow";
        type Type = super::LociWindow;
        type ParentType = adw::ApplicationWindow;

        fn class_init(klass: &mut Self::Class) {
            shumate::SimpleMap::ensure_type();
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for LociWindow {
        fn constructed(&self) {
            self.parent_constructed();
            self.units.set(settings::units());
            self.obj().setup_actions();
            self.obj().setup_map();
            self.obj().setup_geocoding();
            self.obj().setup_planner();
            self.obj().setup_place_panel();
            self.obj().setup_location();
            self.obj().setup_navigation();
            self.obj().setup_accessibility();
        }
    }

    impl WidgetImpl for LociWindow {}
    impl WindowImpl for LociWindow {}
    impl ApplicationWindowImpl for LociWindow {}
    impl AdwApplicationWindowImpl for LociWindow {}
}

glib::wrapper! {
    pub struct LociWindow(ObjectSubclass<imp::LociWindow>)
        @extends gtk::Widget, gtk::Window, gtk::ApplicationWindow, adw::ApplicationWindow,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
                    gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl LociWindow {
    pub fn new<P: IsA<gtk::Application>>(application: &P) -> Self {
        glib::Object::builder()
            .property("application", application)
            .build()
    }

    /// Give icon-only controls an accessible name derived from their tooltip
    /// (already translated by the template), and label the search entry.
    pub(super) fn setup_accessibility(&self) {
        let imp = self.imp();
        for widget in [
            imp.directions_button.upcast_ref::<gtk::Widget>(),
            imp.location_button.upcast_ref::<gtk::Widget>(),
            imp.zoom_in_button.upcast_ref::<gtk::Widget>(),
            imp.zoom_out_button.upcast_ref::<gtk::Widget>(),
            imp.nav_stop_button.upcast_ref::<gtk::Widget>(),
            imp.place_close_button.upcast_ref::<gtk::Widget>(),
            imp.planner_close_button.upcast_ref::<gtk::Widget>(),
            imp.route_cancel_button.upcast_ref::<gtk::Widget>(),
            imp.route_mode_car_button.upcast_ref::<gtk::Widget>(),
            imp.route_mode_bike_button.upcast_ref::<gtk::Widget>(),
            imp.route_mode_foot_button.upcast_ref::<gtk::Widget>(),
        ] {
            if let Some(label) = widget.tooltip_text() {
                widget.update_property(&[gtk::accessible::Property::Label(&label)]);
            }
        }
        if let Some(label) = imp.search_entry.placeholder_text() {
            imp.search_entry
                .update_property(&[gtk::accessible::Property::Label(&label)]);
        }
    }

    fn setup_actions(&self) {
        let saved_profile = settings::map_profile();
        *self.imp().map_profile.borrow_mut() = saved_profile;

        let map_profile_action = gio::SimpleAction::new_stateful(
            "map-profile",
            Some(glib::VariantTy::STRING),
            &saved_profile.setting_value().to_variant(),
        );
        map_profile_action.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |action, param| {
                let Some(value) = param.and_then(|v| v.str()) else { return };
                let profile = MapProfile::from_setting(value);
                action.set_state(&profile.setting_value().to_variant());
                *window.imp().map_profile.borrow_mut() = profile;
                settings::set_map_profile(profile);
                window.start_map_source();
            }
        ));
        self.add_action(&map_profile_action);

        let units_preference = settings::units_preference();
        let units_action = gio::SimpleAction::new_stateful(
            "units",
            Some(glib::VariantTy::STRING),
            &units_preference.to_variant(),
        );
        units_action.connect_activate(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |action, param| {
                let Some(preference) = param.and_then(|v| v.str()) else { return };
                action.set_state(&preference.to_variant());
                settings::set_units_preference(preference);
                window.apply_units(settings::units());
            }
        ));
        self.add_action(&units_action);
    }

    /// Store the resolved units and refresh the visible route preview labels.
    fn apply_units(&self, units: Units) {
        let imp = self.imp();
        imp.units.set(units);
        if imp.route_preview_revealer.reveals_child() {
            Self::update_route_preview_labels(imp);
        }
    }

}
