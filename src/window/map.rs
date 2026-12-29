/* window/map.rs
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
use gtk::{gdk, gio, glib};
use shumate::prelude::*;

use crate::settings;
use crate::sources::{self, MapProfile};
use crate::style::build_style_json;
use crate::util::capitalize;

use super::LociWindow;

static OFFLINE_STYLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static ONLINE_STYLE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

impl LociWindow {
    pub(super) fn setup_map(&self) {
        let imp = self.imp();

        if !shumate::VectorRenderer::is_supported() {
            glib::g_warning!("loci", "ERROR: libshumate was compiled without vector tile support");
            return;
        }

        imp.zoom_in_button.connect_clicked({
            let map = imp.map.clone();
            move |_| {
                if let Some(viewport) = map.viewport() {
                    viewport.set_zoom_level((viewport.zoom_level() + 1.0).min(20.0));
                }
            }
        });
        imp.zoom_out_button.connect_clicked({
            let map = imp.map.clone();
            move |_| {
                if let Some(viewport) = map.viewport() {
                    viewport.set_zoom_level((viewport.zoom_level() - 1.0).max(0.0));
                }
            }
        });

        // Remember the map position so the next launch opens where we left off.
        let window_weak = self.downgrade();
        self.connect_close_request(move |_| {
            if let Some(window) = window_weak.upgrade() {
                if let Some(viewport) = window.imp().map.viewport() {
                    settings::set_last_position(viewport.latitude(), viewport.longitude());
                    settings::set_last_zoom(viewport.zoom_level());
                }
            }
            glib::Propagation::Proceed
        });

        self.start_map_source();
    }

    /// Starts loading the map source matching the current profile.
    pub(super) fn start_map_source(&self) {
        // Cancel previous activation work and bump the generation so late
        // results cannot apply to the newly selected profile.
        if let Some(old_task) = self.imp().map_source_task.borrow_mut().take() {
            old_task.abort();
        }
        let gen = self.imp().map_source_gen.get() + 1;
        self.imp().map_source_gen.set(gen);
        let profile = *self.imp().map_profile.borrow();
        if profile.is_offline() {
            self.activate_scout_then_apply(gen);
        } else {
            self.start_online_source(gen);
        }
    }

    /// Pings OSM Scout Server via D-Bus (which auto-starts it if not running),
    /// waits for the HTTP endpoint to become ready, then applies the offline renderer.
    pub(super) fn activate_scout_then_apply(&self, gen: u64) {
        // Trigger D-Bus auto-start and register as a tracked client in one call.
        // Scout's IdleTracker keeps the server running as long as at least one
        // D-Bus client is registered. Calling Connect() registers our unique D-Bus
        // name; Scout then watches NameOwnerChanged and shuts down only after we
        // disconnect — no periodic keep-alive pings needed.
        let conn = gio::bus_get_future(gio::BusType::Session);
        let window_weak = self.downgrade();
        glib::spawn_future_local(async move {
            if let Ok(bus) = conn.await {
                let _ = bus.call_future(
                    Some("io.github.rinigus.OSMScoutServer"),
                    "/io/github/rinigus/OSMScoutServer",
                    "io.github.rinigus.OSMScoutServer",
                    "Connect",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    10_000,
                ).await;
            }

            let Some(window) = window_weak.upgrade() else {
                return;
            };
            let imp = window.imp();
            if imp.map_source_gen.get() != gen || !imp.map_profile.borrow().is_offline() {
                return;
            }

            // After D-Bus activation, Scout still needs a moment to bind its HTTP port.
            // Poll /v1/activate up to ~5 s on the shared async runtime; the task is
            // aborted if the user switches profile again.
            let task_weak = glib::SendWeakRef::from(window.downgrade());
            let handle = crate::net::spawn(async move {
                let client = crate::net::client();
                let mut ok = false;
                for _ in 0..50 {
                    if let Ok(r) = client
                        .get("http://localhost:8553/v1/activate")
                        .timeout(std::time::Duration::from_millis(500))
                        .send()
                        .await
                    {
                        if r.status().is_success() {
                            ok = true;
                            break;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }

                glib::MainContext::default().invoke(move || {
                    let Some(window) = task_weak.into_weak_ref().upgrade() else {
                        return;
                    };
                    let imp = window.imp();
                    if imp.map_source_gen.get() != gen || !imp.map_profile.borrow().is_offline() {
                        return;
                    }
                    if ok {
                        let json = OFFLINE_STYLE
                            .get_or_init(|| {
                                build_style_json(
                                    sources::OFFLINE_TILE_URL,
                                    sources::OFFLINE_GLYPH_URL,
                                )
                            })
                            .clone();
                        window.apply_renderer(json);
                    } else {
                        window.show_toast(&gettext("OSM Scout Server could not be started"));
                        // Revert menu selection back to online
                        if let Some(action) = window.lookup_action("map-profile") {
                            if let Some(a) = action.downcast_ref::<gio::SimpleAction>() {
                                a.set_state(&MapProfile::Online.setting_value().to_variant());
                            }
                        }
                        *imp.map_profile.borrow_mut() = MapProfile::Online;
                        settings::set_map_profile(MapProfile::Online);
                        window.start_map_source();
                    }
                });
            });
            *imp.map_source_task.borrow_mut() = Some(handle);
        });
    }

    pub(super) fn show_toast(&self, message: &str) {
        let toast = adw::Toast::new(message);
        self.imp().toast_overlay.add_toast(toast);
    }

    /// Fetches the TileJSON from OpenFreeMap on the shared runtime, then applies the renderer.
    pub(super) fn start_online_source(&self, gen: u64) {
        if let Some(style) = ONLINE_STYLE.get() {
            self.apply_renderer(style.clone());
            return;
        }

        let window_weak = glib::SendWeakRef::from(self.downgrade());
        let handle = crate::net::spawn(async move {
            let client = crate::net::client();
            let fetched_url = match client.get(sources::ONLINE_TILEJSON_URL).send().await {
                Ok(response) => match response.json::<serde_json::Value>().await {
                    Ok(json) => json["tiles"][0].as_str().map(str::to_owned),
                    Err(_) => None,
                },
                Err(_) => None,
            };
            let (tile_url, from_tilejson) = match fetched_url {
                Some(url) => (url, true),
                None => {
                    glib::g_debug!("loci", "[tiles] TileJSON fetch failed, using fallback");
                    (sources::ONLINE_TILE_FALLBACK.to_owned(), false)
                }
            };
            let style = build_style_json(&tile_url, sources::ONLINE_GLYPH_URL);

            glib::MainContext::default().invoke(move || {
                let Some(window) = window_weak.into_weak_ref().upgrade() else {
                    return;
                };
                let imp = window.imp();
                // Discard if the user switched profile while we were fetching.
                if imp.map_source_gen.get() != gen
                    || *imp.map_profile.borrow() != MapProfile::Online
                {
                    return;
                }
                if from_tilejson {
                    let _ = ONLINE_STYLE.set(style.clone());
                }
                window.apply_renderer(style);
            });
        });
        *self.imp().map_source_task.borrow_mut() = Some(handle);
    }

    /// Installs a new VectorRenderer and, on the very first call, adds all overlay layers.
    pub(super) fn apply_renderer(&self, style_json: String) {
        let imp = self.imp();
        match shumate::VectorRenderer::new("loci-tiles", &style_json) {
            Ok(renderer) => {
                imp.map.set_map_source(Some(&renderer));

                if !imp.map_initialized.get() {
                    let Some(viewport) = imp.map.viewport() else {
                        glib::g_warning!("loci", "SimpleMap has no viewport");
                        return;
                    };
                    imp.map_initialized.set(true);

                    let (lat, lon) = settings::last_position().unwrap_or((52.5200, 13.4050));
                    viewport.set_zoom_level(settings::last_zoom());
                    viewport.set_location(lat, lon);

                    let marker_layer = shumate::MarkerLayer::new(&viewport);
                    imp.map.add_overlay_layer(&marker_layer);
                    *imp.marker_layer.borrow_mut() = Some(marker_layer);

                    let location_layer = shumate::MarkerLayer::new(&viewport);
                    imp.map.add_overlay_layer(&location_layer);

                    let location_marker = shumate::Marker::new();
                    let dot = gtk::Box::builder().width_request(18).height_request(18).build();
                    dot.add_css_class("location-dot");
                    location_marker.set_child(Some(&dot));
                    location_layer.add_marker(&location_marker);
                    *imp.location_marker.borrow_mut() = Some(location_marker);
                    *imp.location_layer.borrow_mut() = Some(location_layer);

                    let route_layer = shumate::PathLayer::new(&viewport);
                    route_layer.set_stroke_width(5.0);
                    route_layer.set_stroke_color(Some(&gdk::RGBA::new(0.2, 0.5, 1.0, 0.9)));
                    imp.map.add_overlay_layer(&route_layer);
                    *imp.route_layer.borrow_mut() = Some(route_layer);

                    imp.map.connect_symbol_clicked(glib::clone!(
                        #[weak(rename_to = window)]
                        self,
                        move |_, event| {
                            window.on_symbol_tapped(event);
                        }
                    ));
                }
            }
            Err(e) => glib::g_warning!("loci", "VectorRenderer::new error: {e}"),
        }
    }

    pub(super) fn setup_place_panel(&self) {
        let imp = self.imp();

        imp.place_close_button.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| { window.imp().place_revealer.set_reveal_child(false); }
        ));

        imp.place_navigate_button.connect_clicked(glib::clone!(
            #[weak(rename_to = window)]
            self,
            move |_| {
                let imp = window.imp();
                let coords = *imp.tapped_place_coords.borrow();
                let name = imp.tapped_place_name.borrow().clone();
                if let Some((lat, lon)) = coords {
                    imp.place_revealer.set_reveal_child(false);
                    window.request_route_preview((lat, lon), name);
                }
            }
        ));
    }

    pub(super) fn on_symbol_tapped(&self, event: &shumate::SymbolEvent) {
        use shumate::prelude::LocationExt;

        let source_layer = match event.source_layer() {
            Some(s) => s.to_string(),
            None => return,
        };

        let lat = event.latitude();
        let lon = event.longitude();

        let (name, subtitle) = match source_layer.as_str() {
            "poi" => {
                let name = event.tag("name").map(|s| s.to_string()).unwrap_or_default();
                if name.is_empty() { return; }
                let class = event.tag("class")
                    .or_else(|| event.tag("subclass"))
                    .map(|s| capitalize(s.as_str()))
                    .unwrap_or_default();
                (name, class)
            }
            "place" => {
                let name = event.tag("name").map(|s| s.to_string()).unwrap_or_default();
                if name.is_empty() { return; }
                let class = event.tag("class").map(|s| capitalize(s.as_str())).unwrap_or_default();
                (name, class)
            }
            "transportation_name" => {
                let name = event.tag("name").map(|s| s.to_string()).unwrap_or_default();
                if name.is_empty() { return; }
                let class = event.tag("class").map(|s| capitalize(s.as_str())).unwrap_or_default();
                (name, class)
            }
            "housenumber" => {
                let number = event.tag("housenumber").map(|s| s.to_string()).unwrap_or_default();
                if number.is_empty() { return; }
                (number, gettext("House number"))
            }
            _ => return,
        };

        let imp = self.imp();
        imp.place_name_label.set_text(&name);
        imp.place_subtitle_label.set_text(&subtitle);
        imp.place_subtitle_label.set_visible(!subtitle.is_empty());
        *imp.tapped_place_coords.borrow_mut() = Some((lat, lon));
        *imp.tapped_place_name.borrow_mut() = name.to_owned();

        // Hide other panels to avoid overlap
        imp.route_preview_revealer.set_reveal_child(false);

        imp.place_revealer.set_reveal_child(true);
    }

}
