/* net.rs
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

//! Shared async network runtime and HTTP client.
//!
//! A small multi-threaded runtime is used for network work and the location
//! service. Tasks can be aborted when the UI supersedes a request instead of
//! leaving uncancellable blocking threads behind.

use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("loci-net")
            .enable_all()
            .build()
            .expect("failed to build network runtime")
    })
}

pub(crate) fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime().spawn(future)
}

/// Shared HTTP client used by every network call in the app.
///
/// Always sends a descriptive `User-Agent`: public endpoints (notably the
/// FOSSGIS OSRM instance at routing.openstreetmap.de) reject anonymous requests
/// with `403 Forbidden`. Reusing a single client also gives us connection
/// pooling and a request timeout instead of a fresh TLS handshake per call.
pub(crate) fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!(
                "loci/",
                env!("CARGO_PKG_VERSION"),
                " (+https://github.com/nico359/loci)"
            ))
            .timeout(Duration::from_secs(15))
            .build()
            .expect("failed to build reqwest client")
    })
}
