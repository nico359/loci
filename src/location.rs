/* location.rs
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

use ashpd::desktop::location::{Accuracy, CreateSessionOptions, LocationProxy};
use ashpd::desktop::Session;
use futures_util::StreamExt;
use gtk::glib;

pub type LocationFix = (f64, f64, Option<f64>, Option<f64>);

/// Commands controlling whether the portal location stream should be active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocationCommand {
    Start,
    Pause,
}

async fn open_location_stream() -> ashpd::Result<(
    LocationProxy,
    Session<LocationProxy>,
    impl futures_util::Stream<Item = ashpd::desktop::location::Location>,
)> {
    let proxy = LocationProxy::new().await?;

    let session = proxy
        .create_session(
            CreateSessionOptions::default()
                .set_accuracy(Accuracy::Exact)
                .set_distance_threshold(0u32)
                .set_time_threshold(1u32),
        )
        .await?;

    // Subscribe before start so we never miss the first fix.
    let stream = proxy.receive_location_updated().await?;

    proxy.start(&session, None, Default::default()).await?;

    Ok((proxy, session, stream))
}

/// Manage the XDG Location portal stream, starting and closing sessions in
/// response to [`LocationCommand`]s. Each fix is sent as
/// `(lat, lon, Option<heading_deg>, Option<speed>)` over `tx` until the
/// receiver is dropped.
///
/// The session is explicitly closed on pause so GeoClue can release the GPS
/// hardware; on resume a fresh session is opened and warmed up again.
/// Async — run inside a tokio runtime.
pub async fn run_location_service(
    tx: tokio::sync::mpsc::UnboundedSender<LocationFix>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<LocationCommand>,
) {
    let mut active = false;

    loop {
        if !active {
            match commands.recv().await {
                Some(LocationCommand::Start) => active = true,
                Some(LocationCommand::Pause) => continue,
                None => break,
            }
        }

        let (_proxy, session, stream) = match open_location_stream().await {
            Ok(parts) => parts,
            Err(e) => {
                glib::g_warning!("loci", "[location] portal error: {e}");
                // Wait for the next command instead of spinning on errors.
                match commands.recv().await {
                    Some(LocationCommand::Start) => continue,
                    Some(LocationCommand::Pause) => {
                        active = false;
                        continue;
                    }
                    None => break,
                }
            }
        };

        let mut stream = Box::pin(stream);
        loop {
            tokio::select! {
                biased;
                command = commands.recv() => {
                    match command {
                        Some(LocationCommand::Pause) => {
                            active = false;
                            break;
                        }
                        // Already streaming; ignore redundant Start commands.
                        Some(LocationCommand::Start) => {}
                        None => {
                            let _ = session.close().await;
                            return;
                        }
                    }
                }
                maybe_location = stream.next() => {
                    match maybe_location {
                        Some(location) => {
                            // GeoClue uses -1.0 for "unknown heading" (filtered to None by ashpd) and
                            // sometimes 360.0 as a second sentinel. Reject anything outside [0, 360).
                            let heading = location.heading().filter(|&h| h >= 0.0 && h < 360.0);
                            let speed = location.speed().filter(|&s| s >= 0.0);
                            glib::g_debug!("loci", "[location] fix: {:.5}, {:.5}  acc={}m  heading={:?} speed={:?}",
                                location.latitude(), location.longitude(), location.accuracy(),
                                heading, speed);
                            if tx
                                .send((location.latitude(), location.longitude(), heading, speed))
                                .is_err()
                            {
                                let _ = session.close().await;
                                return;
                            }
                        }
                        None => {
                            glib::g_warning!("loci", "[location] portal stream ended");
                            break;
                        }
                    }
                }
            }
        }

        // Close the portal session so the location backend stops requesting
        // fixes. Ignore errors if the session is already gone.
        let _ = session.close().await;

        // If the stream ended unexpectedly while still active, wait briefly
        // before reopening, but keep processing Pause commands meanwhile.
        if active {
            tokio::select! {
                biased;
                command = commands.recv() => match command {
                    Some(LocationCommand::Start) => {}
                    Some(LocationCommand::Pause) | None => active = false,
                },
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
        }
    }
}
