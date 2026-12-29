/* window/search.rs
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
use adw::subclass::prelude::*;
use gtk::glib;
use shumate::prelude::*;

use crate::geocoding::PhotonFeature;
use crate::sources::MapProfile;

use super::LociWindow;

impl LociWindow {
    pub(super) fn setup_geocoding(&self) {
        let imp = self.imp();

        // Main search entry: on select, pan map, place marker, fetch route from GPS origin
        let suppress_search = std::rc::Rc::new(std::cell::Cell::new(false));
        attach_geocoding_popover(
            &imp.search_entry.get(),
            suppress_search, // main search doesn't set_text, flag unused but required
            None, // no next field → dismiss keyboard after selection
            {
                let window_weak = self.downgrade();
                move || {
                    window_weak
                        .upgrade()
                        .map(|w| {
                            let imp = w.imp();
                            (*imp.map_profile.borrow(), *imp.current_location.borrow())
                        })
                        .unwrap_or_else(|| (MapProfile::Online, None))
                }
            },
            {
                let window_weak = self.downgrade();
                move |feat| {
                    let Some(window) = window_weak.upgrade() else { return };
                    let imp = window.imp();
                    let (lat, lon) = (feat.lat, feat.lon);
                    let dest_name = feat.name.clone();

                    // Pan map and place marker
                    if let Some(viewport) = imp.map.viewport() {
                        viewport.set_zoom_level(14.0);
                        viewport.set_location(lat, lon);
                    }

                    if let Some(layer) = imp.marker_layer.borrow().as_ref() {
                        layer.remove_all();
                        let marker = shumate::Marker::new();
                        let img = gtk::Image::builder()
                            .icon_name("map-marker-symbolic")
                            .pixel_size(32)
                            .build();
                        img.add_css_class("accent");
                        marker.set_child(Some(&img));
                        marker.set_location(lat, lon);
                        layer.add_marker(&marker);
                    }

                    window.request_route_preview((lat, lon), dest_name);
                }
            },
        );
    }

    pub(super) fn setup_planner(&self) {
        let imp = self.imp();

        // Close button — untoggle the directions button to collapse the panel
        imp.planner_close_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                let Some(window) = window_weak.upgrade() else { return };
                let imp = window.imp();
                imp.directions_button.set_active(false);
                imp.planner_revealer.set_reveal_child(false);
            }
        });

        // Toggle planner panel visibility
        imp.directions_button.connect_toggled({
            let window_weak = self.downgrade();
            move |btn| {
                let Some(window) = window_weak.upgrade() else { return };
                let imp = window.imp();
                let active = btn.is_active();
                imp.planner_revealer.set_reveal_child(active);
                // Hide route preview and nav banner when opening planner
                if active {
                    imp.route_preview_revealer.set_reveal_child(false);
                    imp.place_revealer.set_reveal_child(false);
                }
            }
        });

        // From entry: geocode → store planner_from_coords, then move focus to To entry
        let suppress_from = std::rc::Rc::new(std::cell::Cell::new(false));
        attach_geocoding_popover(
            &imp.planner_from_entry.get(),
            suppress_from.clone(),
            Some(imp.planner_to_entry.get().upcast::<gtk::Widget>()), // focus To next
            {
                let window_weak = self.downgrade();
                move || {
                    window_weak
                        .upgrade()
                        .map(|w| {
                            let imp = w.imp();
                            (*imp.map_profile.borrow(), *imp.current_location.borrow())
                        })
                        .unwrap_or_else(|| (MapProfile::Online, None))
                }
            },
            {
                let window_weak = self.downgrade();
                let suppress_from = suppress_from.clone();
                move |feat| {
                    let Some(window) = window_weak.upgrade() else { return };
                    let imp = window.imp();
                    *imp.planner_from_coords.borrow_mut() = Some((feat.lat, feat.lon));
                    suppress_from.set(true);
                    imp.planner_from_entry.set_text(&feat.name);
                }
            },
        );

        // To entry: geocode → store planner_to_coords + name, dismiss keyboard
        let suppress_to = std::rc::Rc::new(std::cell::Cell::new(false));
        attach_geocoding_popover(
            &imp.planner_to_entry.get(),
            suppress_to.clone(),
            None, // no next field → dismiss keyboard
            {
                let window_weak = self.downgrade();
                move || {
                    window_weak
                        .upgrade()
                        .map(|w| {
                            let imp = w.imp();
                            (*imp.map_profile.borrow(), *imp.current_location.borrow())
                        })
                        .unwrap_or_else(|| (MapProfile::Online, None))
                }
            },
            {
                let window_weak = self.downgrade();
                let suppress_to = suppress_to.clone();
                move |feat| {
                    let Some(window) = window_weak.upgrade() else { return };
                    let imp = window.imp();
                    *imp.planner_to_coords.borrow_mut() = Some((feat.lat, feat.lon));
                    *imp.planner_to_name.borrow_mut() = feat.name.clone();
                    suppress_to.set(true);
                    imp.planner_to_entry.set_text(&feat.name);

                    // Pan map to destination
                    if let Some(viewport) = imp.map.viewport() {
                        viewport.set_zoom_level(14.0);
                        viewport.set_location(feat.lat, feat.lon);
                    }
                }
            },
        );

        // "Get Directions" button
        imp.planner_go_button.connect_clicked({
            let window_weak = self.downgrade();
            move |_| {
                let Some(window) = window_weak.upgrade() else { return };
                let imp = window.imp();

                // Resolve origin: explicit From entry or current GPS location
                let origin = imp.planner_from_coords.borrow()
                    .or_else(|| *imp.current_location.borrow());

                let Some(origin) = origin else {
                    // Show a subtle indicator in the From field
                    imp.planner_from_entry.add_css_class("error");
                    glib::timeout_add_local_once(std::time::Duration::from_secs(2), {
                        let entry = imp.planner_from_entry.get();
                        move || { entry.remove_css_class("error"); }
                    });
                    return;
                };

                let Some(dest) = *imp.planner_to_coords.borrow() else {
                    imp.planner_to_entry.add_css_class("error");
                    glib::timeout_add_local_once(std::time::Duration::from_secs(2), {
                        let entry = imp.planner_to_entry.get();
                        move || { entry.remove_css_class("error"); }
                    });
                    return;
                };

                let dest_name = imp.planner_to_name.borrow().clone();

                // Close planner, show route preview
                imp.directions_button.set_active(false);

                window.request_route_preview_from(origin, dest, dest_name);
            }
        });
    }

}

/// Bridge trait so `attach_geocoding_popover` works with both `gtk::SearchEntry`
/// (activate from `SearchEntryExt`) and `gtk::Entry` (activate from `EntryExt`).
trait ConnectActivate {
    fn connect_activate_cb<F: Fn() + 'static>(&self, f: F);
}
impl ConnectActivate for gtk::SearchEntry {
    fn connect_activate_cb<F: Fn() + 'static>(&self, f: F) {
        self.connect_activate(move |_| f());
    }
}
impl ConnectActivate for gtk::Entry {
    fn connect_activate_cb<F: Fn() + 'static>(&self, f: F) {
        gtk::prelude::EntryExt::connect_activate(self, move |_| f());
    }
}

/// Attach a Photon geocoding autocomplete popover to any `GtkEntry`-like widget.
///
/// `on_select` is called on the main thread when the user taps a result row.
/// It receives a clone of the selected `PhotonFeature`.
fn attach_geocoding_popover<E, F, P>(
    entry: &E,
    suppress: std::rc::Rc<std::cell::Cell<bool>>,
    next_focus: Option<gtk::Widget>,
    get_profile: P,
    on_select: F,
)
where
    E: gtk::prelude::EditableExt
        + gtk::prelude::WidgetExt
        + ConnectActivate
        + glib::object::ObjectExt
        + Clone
        + 'static,
    F: Fn(PhotonFeature) + Clone + 'static,
    P: Fn() -> (MapProfile, Option<(f64, f64)>) + Clone + 'static,
{
    let list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list_box.add_css_class("boxed-list");

    let scrolled = gtk::ScrolledWindow::builder()
        .child(&list_box)
        .max_content_height(320)
        .propagate_natural_height(true)
        .min_content_width(300)
        .build();

    let popover = gtk::Popover::builder()
        .child(&scrolled)
        .has_arrow(false)
        .position(gtk::PositionType::Bottom)
        .autohide(false)
        .can_focus(false)
        .build();
    popover.set_parent(entry);

    let results_store: std::rc::Rc<std::cell::RefCell<Vec<PhotonFeature>>> =
        std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));

    // Fills the popover with a list of places (search results or history).
    let render: std::rc::Rc<dyn Fn(Vec<PhotonFeature>)> = {
        let list_box = list_box.clone();
        let popover = popover.clone();
        let results_store = results_store.clone();
        std::rc::Rc::new(move |items: Vec<PhotonFeature>| {
            while let Some(child) = list_box.first_child() {
                list_box.remove(&child);
            }
            *results_store.borrow_mut() = items.clone();
            if items.is_empty() {
                popover.popdown();
                return;
            }
            for feat in &items {
                let row = gtk::ListBoxRow::new();
                let hbox = gtk::Box::new(gtk::Orientation::Horizontal, 8);
                hbox.set_margin_start(12);
                hbox.set_margin_end(12);
                hbox.set_margin_top(8);
                hbox.set_margin_bottom(8);

                let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
                vbox.set_hexpand(true);

                let name_lbl = gtk::Label::builder()
                    .label(&feat.name)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                let sub_lbl = gtk::Label::builder()
                    .label(&feat.subtitle)
                    .xalign(0.0)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                sub_lbl.add_css_class("caption");
                sub_lbl.add_css_class("dim-label");

                vbox.append(&name_lbl);
                vbox.append(&sub_lbl);
                hbox.append(&vbox);
                row.set_child(Some(&hbox));
                list_box.append(&row);
            }
            popover.popup();
        })
    };

    // True while this entry genuinely has keyboard focus.
    // Managed exclusively by EventControllerFocus so it's never affected by
    // transient GTK-internal focus changes caused by popup().
    let entry_focused: std::rc::Rc<std::cell::Cell<bool>> =
        std::rc::Rc::new(std::cell::Cell::new(false));

    // True after a result is selected; prevents any in-flight result from
    // re-opening the popover even if focus hasn't left yet.
    let suppress_popup: std::rc::Rc<std::cell::Cell<bool>> =
        std::rc::Rc::new(std::cell::Cell::new(false));

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(u64, Vec<PhotonFeature>)>();

    // search_gen is declared early so the focus controller can increment it
    // on leave (cancelling any pending debounce timer).
    let search_gen: std::rc::Rc<std::cell::Cell<u64>> =
        std::rc::Rc::new(std::cell::Cell::new(0));

    // At most one search request is in flight; superseded ones are aborted.
    let search_task: std::rc::Rc<std::cell::RefCell<Option<tokio::task::JoinHandle<()>>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let cancel_search = {
        let search_task = search_task.clone();
        std::rc::Rc::new(move || {
            if let Some(handle) = search_task.borrow_mut().take() {
                handle.abort();
            }
        })
    };
    let spawn_search = {
        let search_task = search_task.clone();
        let tx = tx.clone();
        std::rc::Rc::new(
            move |query: String,
                  profile: MapProfile,
                  near: Option<(f64, f64)>,
                  gen: u64| {
                if let Some(handle) = search_task.borrow_mut().take() {
                    handle.abort();
                }
                let tx = tx.clone();
                let handle = crate::net::spawn(async move {
                    let results = crate::sources::search(profile, &query, near).await;
                    let _ = tx.send((gen, results));
                });
                *search_task.borrow_mut() = Some(handle);
            },
        )
    };

    // Results are delivered asynchronously on the main loop; each one carries
    // the generation of the query that produced it so stale responses are
    // simply dropped. No polling timer is needed.
    {
        let render = render.clone();
        let suppress_popup = suppress_popup.clone();
        let entry_focused = entry_focused.clone();
        let search_gen = search_gen.clone();
        glib::spawn_future_local(async move {
            while let Some((gen, results)) = rx.recv().await {
                if gen != search_gen.get() || suppress_popup.get() || !entry_focused.get() {
                    continue;
                }
                render(results);
            }
        });
    }

    // Track enter/leave explicitly.  On leave, dismiss the popover and bump
    // search_gen so both pending debounce timers and in-flight network
    // results from this session are discarded.
    {
        let focus_ctrl = gtk::EventControllerFocus::new();
        focus_ctrl.connect_enter({
            let ef = entry_focused.clone();
            let entry = entry.clone();
            let render = render.clone();
            let sp = suppress_popup.clone();
            let sg = search_gen.clone();
            let cancel_search = cancel_search.clone();
            move |_| {
                ef.set(true);
                sg.set(sg.get() + 1);
                cancel_search();
                // With an empty field, offer the recently used places.
                if entry.text().is_empty() {
                    sp.set(false);
                    render(crate::history::load());
                }
            }
        });
        focus_ctrl.connect_leave({
            let ef = entry_focused.clone();
            let popover = popover.clone();
            let sg = search_gen.clone();
            let sp = suppress_popup.clone();
            let cancel_search = cancel_search.clone();
            move |_| {
                ef.set(false);
                popover.popdown();
                // Invalidate and abort any in-flight search or debounce so
                // stale results are discarded even after focus returns.
                sg.set(sg.get() + 1);
                cancel_search();
                // Also reset suppress_popup so the entry is ready next time.
                sp.set(false);
            }
        });
        entry.add_controller(focus_ctrl);
    }

    // Search on Enter
    entry.connect_activate_cb({
        let entry = entry.clone();
        let get_profile = get_profile.clone();
        let search_gen = search_gen.clone();
        let spawn_search = spawn_search.clone();
        move || {
            let query = entry.text().to_string();
            if query.is_empty() { return; }
            let gen = search_gen.get() + 1;
            search_gen.set(gen);
            let (profile, near) = get_profile();
            spawn_search(query, profile, near, gen);
        }
    });

    // Debounced search-as-you-type
    entry.connect_changed({
        let popover = popover.clone();
        let suppress = suppress.clone();
        let suppress_popup = suppress_popup.clone();
        let search_gen = search_gen.clone();
        let entry = entry.clone();
        let render = render.clone();
        let cancel_search = cancel_search.clone();
        let spawn_search = spawn_search.clone();
        move |_| {
            // Ignore programmatic text changes (e.g. set_text after selection)
            if suppress.get() {
                suppress.set(false);
                return;
            }
            // User is typing again → allow popup again
            suppress_popup.set(false);
            let query = entry.text().to_string();
            if query.is_empty() {
                // Cancel any in-flight query and offer recent places again.
                search_gen.set(search_gen.get() + 1);
                cancel_search();
                render(crate::history::load());
                return;
            }
            if query.len() < 3 {
                search_gen.set(search_gen.get() + 1);
                cancel_search();
                popover.popdown();
                return;
            }
            let gen = search_gen.get() + 1;
            search_gen.set(gen);
            cancel_search();
            let sg = search_gen.clone();
            let get_profile = get_profile.clone();
            let spawn_search = spawn_search.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
                if sg.get() != gen { return; }
                let (profile, near) = get_profile();
                spawn_search(query, profile, near, gen);
            });
        }
    });

    // On row tap: call the user's callback, then manage keyboard focus
    list_box.connect_row_activated({
        let popover = popover.clone();
        let suppress_popup = suppress_popup.clone();
        let results_store = results_store.clone();
        let entry = entry.clone();
        let search_gen = search_gen.clone();
        let cancel_search = cancel_search.clone();
        move |_, row| {
            let results = results_store.borrow();
            if let Some(feat) = results.get(row.index() as usize) {
                let feat = feat.clone();
                drop(results);
                suppress_popup.set(true); // block any in-flight search from re-opening
                search_gen.set(search_gen.get() + 1);
                cancel_search();
                popover.popdown();
                crate::history::record(&feat);
                on_select(feat);
                // Move focus: to next field (keeps keyboard open) or dismiss keyboard
                if let Some(w) = &next_focus {
                    w.grab_focus();
                } else {
                    // Clear window focus → virtual keyboard dismisses
                    if let Some(root) = entry.root() {
                        if let Ok(win) = root.downcast::<gtk::Window>() {
                            gtk::prelude::GtkWindowExt::set_focus(&win, None::<&gtk::Widget>);
                        }
                    }
                }
            }
        }
    });
}
